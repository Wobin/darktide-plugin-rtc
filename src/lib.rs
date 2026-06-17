use std::ffi::{CString, c_char};
use std::sync::OnceLock;

mod plugin;
mod stingray_sdk;

use plugin::Plugin;
use stingray_sdk::{GetApiFunction, PluginApi, PluginApiID};

/// The name that the plugin is registered to the engine as.
/// Must be unique across all plugins.
pub const PLUGIN_NAME: &str = "darktide-plugin-rtc";
/// The module that Lua functions are assigned to.
pub const MODULE_NAME: &str = "RTC";

static PLUGIN: OnceLock<Plugin> = OnceLock::new();

#[unsafe(no_mangle)]
pub extern "C" fn get_name() -> *const c_char {
    // The engine calls this repeatedly, so it must be cheap and must return a
    // pointer that stays valid for the lifetime of the process. Back it with a
    // process-lifetime CString. (The original returned a pointer into a CString
    // that was dropped on return - a use-after-free.)
    static NAME: OnceLock<CString> = OnceLock::new();
    NAME.get_or_init(|| CString::new(PLUGIN_NAME).expect("plugin name has no interior NUL"))
        .as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn setup_game(get_engine_api: GetApiFunction) {
    let plugin = Plugin::new(get_engine_api);
    plugin.setup_game();
    PLUGIN
        .set(plugin)
        .expect("Failed to initalize global plugin object.");

    // A Rust panic in any `extern "C"` slot aborts the whole engine (panics can't
    // unwind across the FFI boundary), and the panic text goes to stderr which
    // Darktide does not capture. Route panic info through the engine logger so it
    // lands in the console log, and pair this with catch_unwind in update_game so a
    // panic degrades to a logged error instead of killing the game.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(plugin) = PLUGIN.get() {
            plugin.log.error(PLUGIN_NAME, format!("PANIC: {info}"));
        }
        previous(info);
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn loaded(_get_engine_api: GetApiFunction) {
    // Called by the engine to initialize the plugin once it has been loaded into
    // memory, and then again periodically. The engine invokes this slot, so it
    // must not be null. A no-op is sufficient (matches the stock plugins); real
    // setup happens in `setup_game`.
}

#[unsafe(no_mangle)]
pub extern "C" fn shutdown_game() {
    // The engine calls `shutdown_game` during early boot, BEFORE `setup_game`,
    // so `PLUGIN` may not be initialized yet. (The original `unwrap_unchecked()`
    // was UB there - it produced a garbage `Plugin` reference and faulted through
    // a tokio Mutex, crashing the engine during boot.) Guard it like `update_game`.
    if let Some(plugin) = PLUGIN.get() {
        plugin.shutdown_game();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn update_game(dt: f32) {
    // The engine starts calling `update_game` as soon as the plugin is discovered, which
    // can be before `setup_game` runs, so `PLUGIN` may not be initialized yet.
    if let Some(plugin) = PLUGIN.get() {
        // Never let a panic in the per-frame update path cross the `extern "C"`
        // boundary - that aborts the engine. The panic hook (set in setup_game)
        // logs the cause; here we just swallow it so the game keeps running.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            plugin.update_game(dt);
        }));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn get_plugin_api(id: PluginApiID) -> *mut PluginApi {
    if id == PluginApiID::PLUGIN_API_ID {
        let api = PluginApi {
            get_name: Some(get_name),
            setup_game: Some(setup_game),
            loaded: Some(loaded),
            update_game: Some(update_game),
            shutdown_game: Some(shutdown_game),
            ..Default::default()
        };

        // The engine reads more of the PluginApi struct than the vendored header
        // declares. The full Stingray PluginApi (see the official SDK header) is
        // ~0x1A8 bytes - it continues past `shutdown_game` with register_world,
        // unregister_world, units_spawned, units_unspawned, debug_draw,
        // get_render_env, render and a `void *reserved[32]` tail. The SDK doc
        // says unsupported functions may be left NULL, so zero-filling those
        // trailing bytes is the sanctioned representation. A bare heap
        // `Box<PluginApi>` instead left allocator metadata there, which the
        // engine dereferenced as a pointer and crashed on (access violation).
        // Stock C++ plugins return a `static` struct whose trailing bytes are
        // zeroed `.data` - same effect. 0x200 of zeroed tail comfortably covers
        // the full struct plus margin.
        #[repr(C)]
        struct PaddedPluginApi {
            api: PluginApi,
            _tail: [u8; 0x200],
        }
        let boxed = Box::new(PaddedPluginApi {
            api,
            _tail: [0; 0x200],
        });
        // `api` is the first field (repr(C)), so this is also a valid `*mut PluginApi`.
        Box::into_raw(boxed) as *mut PluginApi
    } else {
        std::ptr::null_mut()
    }
}
