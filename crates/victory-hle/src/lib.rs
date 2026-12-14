//! Our implementation of the Xbox system API surface.
//!
//! A title imports from three kinds of DLLs, and each gets its own policy:
//!
//! | kind | examples | handled by |
//! |------|----------|------------|
//! | Windows API sets the console shares with PC | `api-ms-win-core-synch-*`, `ws2_32.dll` | host pass-through, overridden here where console behaviour differs (paths, memory) |
//! | console-only system APIs | `xgameruntime.dll`, `xmem.dll`, `d3d12_xs.dll` | implemented here, in [`modules`] |
//! | anything else | | an unimplemented-import stub from the loader |
//!
//! Resolution order for every import: an implementation in [`modules`],
//! then the host if [`HostPolicy`] allows that DLL, then `Missing`.

#[cfg(windows)]
mod exit_game;
mod host;
mod image_watch;
#[cfg(all(windows, feature = "diagnostics"))]
pub use victory_gpu::frame_phase;
pub use victory_gpu::frames_begun;
/// What `VICTORY_HWRT` is for a launch that did not say.
#[cfg(windows)]
pub use victory_gpu::hwrt::by_default as hardware_ray_tracing_by_default;

pub mod modules;
/// The direct 1:1 mouse camera (`VICTORY_MOUSE_CAMERA=direct|native|1`, with
/// `VICTORY_KBM_GTA=1`; off by default), for the launcher to place.
#[cfg(windows)]
pub use modules::gameinput::mousehook;
/// Keyboard driving, pilot-seat keys and the vehicle camera's auto-centre for
/// the keyboard-and-mouse layer (`VICTORY_KBM_GTA=1`; off without it), for
/// the launcher to place.
#[cfg(windows)]
pub use modules::gameinput::vehicle;
/// The mouse on the title's world map for the keyboard-and-mouse layer
/// (`VICTORY_KBM_GTA=1`; `VICTORY_MAP_MOUSE=0` off), for the launcher to place.
#[cfg(windows)]
pub use modules::gameinput::mapmouse;
/// Keyboard key caps in place of the title's Xbox button pictures for the
/// keyboard-and-mouse layer (`VICTORY_KBM_GTA=1`; `VICTORY_PROMPTS`), for the
/// launcher to place.
#[cfg(windows)]
pub use modules::gameinput::prompts;
/// The title's record sets kept from passing their 16-bit capacity
/// (`VICTORY_RECORD_GUARD`, on; from Darner e41113d2), for the launcher to
/// place.
#[cfg(windows)]
pub mod record_guard;
/// The title's streamed chunks told to the layer, which ends a root view's
/// refresh with the chunk it starts in (`VICTORY_ROOT_VIEW_CHUNK`, on) and
/// counts in diagnostics builds (`VICTORY_STREAMED_COUNT=1`, off); from
/// larp; issue #138; for the launcher to place.
#[cfg(windows)]
pub mod streamed_chunks;
/// The streaming pager's two windows made one (`VICTORY_PAGER_ONE_WINDOW=1`,
/// off; after larp's arena published as both; issue #138), for the launcher
/// to place.
#[cfg(windows)]
pub mod one_window;
/// The streaming pager's resource maps served from an arena by larp's
/// allocator (`VICTORY_PAGER_ARENA`), issue #138.
#[cfg(windows)]
pub mod pager_arena;
/// Who asks the streaming pager for its page mappings, counted by call
/// site (`VICTORY_MAP_SOURCES=1`, diagnostics builds; issue #138), for the
/// launcher to place.
#[cfg(all(windows, feature = "diagnostics"))]
pub mod map_sources;
/// The title's render phases timed and its recording threads' job queue
/// reordered (`VICTORY_PHASE_TIMES`, off; `VICTORY_PHASE_ORDER`, on;
/// issue #143), for the launcher to place.
#[cfg(windows)]
pub mod phase_times;
/// The title's job workers woken when its main thread waits for a task
/// graph (`VICTORY_JOIN_WAKE`, on from 12 logical processors; `report`
/// counts; from VictoryX-dev/Revive #106 and MrEikka/jaxe; issue #151), for
/// the launcher to place. Its rules are tested on any host.
pub mod join_wake;
mod registry;
pub mod runtime;
/// Story-mode cheats by the game's own functions, asked for with key chords
/// (`VICTORY_CHEATS=1`; off by default). Ported from ReTerryDavis/ReVIctory.
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod title_cheats;

pub use host::HostPolicy;
pub use registry::{HleExport, HleModule, registry};
pub use victory_gpu::console;
#[cfg(all(windows, feature = "diagnostics"))]
pub use victory_gpu::replay;

#[cfg(windows)]
pub use victory_gpu::pipeline::known as known_pipelines;
/// Renderer port #2's switch and marks, for the launcher.
#[cfg(windows)]
pub use victory_gpu::port_descriptors;

/// Makes the pause menu's **Exit Game** item end the title as its window's
/// close button does, rather than the scripts loading the last save
/// (`victory_loader::graphics_menu` shows the item; build 1.0.2.1;
/// `VICTORY_EXIT_GAME=0` leaves it to the title). From ReTerryDavis/ReVIctory
/// 861af2f, itself gamingwithhomie/larp #613 (GPL-3.0-or-later).
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn install_exit_game(base: usize, size: usize) {
    // SAFETY: forwarded from the caller.
    unsafe { exit_game::install(base, size) };
}

use victory_loader::{ImportResolver, Provenance, Resolution};
use victory_pe::ImportSymbol;

/// Resolves a title's imports against our runtime and the host.
#[derive(Debug, Default)]
pub struct HleResolver {
    pub host: HostPolicy,
}

impl HleResolver {
    pub fn new(host: HostPolicy) -> Self {
        HleResolver { host }
    }

    /// Where an import would come from, without binding anything.
    pub fn classify(&self, dll: &str, symbol: &ImportSymbol) -> Option<Provenance> {
        match self.resolve(dll, symbol) {
            Resolution::Found { provenance, .. } => Some(provenance),
            Resolution::Missing => None,
        }
    }
}

impl ImportResolver for HleResolver {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        // Ordinal imports look up `#n`.
        if let Some(address) = registry::lookup(dll, &symbol.to_string()) {
            return Resolution::Found {
                address,
                provenance: Provenance::Hle,
            };
        }
        match self.host.resolve(dll, symbol) {
            Some(address) => Resolution::Found {
                address,
                provenance: Provenance::Host,
            },
            None => Resolution::Missing,
        }
    }
}

// The registry is code-only, so the "Missing" outcome can be checked on any
// host; host pass-through itself needs Windows.
#[cfg(test)]
mod tests {
    use super::*;

    fn name(n: &str) -> ImportSymbol {
        ImportSymbol::Name {
            hint: 0,
            name: n.into(),
        }
    }

    #[test]
    fn console_api_resolves_to_hle() {
        let r = HleResolver::new(HostPolicy::none());
        assert_eq!(
            r.classify("XGameRuntime.dll", &name("XGameRuntimeInitialize")),
            Some(Provenance::Hle)
        );
    }

    #[test]
    fn strict_policy_reports_missing() {
        let r = HleResolver::new(HostPolicy::none());
        assert_eq!(
            r.classify("api-ms-win-core-synch-l1-1-0.dll", &name("Sleep")),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn shared_api_sets_pass_through_to_host() {
        let r = HleResolver::default();
        assert_eq!(
            r.classify("api-ms-win-core-synch-l1-2-0.dll", &name("Sleep")),
            Some(Provenance::Host)
        );
        // Console-only DLLs never pass through.
        assert_eq!(
            r.classify("xmem.dll", &name("XMemSetAllocationHooks")),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn overrides_win_over_host() {
        let r = HleResolver::default();
        assert_eq!(
            r.classify(
                "api-ms-win-core-libraryloader-l1-2-0.dll",
                &name("GetModuleHandleW")
            ),
            Some(Provenance::Hle)
        );
    }

    // #510: the RPC runtime's GUID calls are ours, so the DLL itself stays
    // outside the host policy (its own `ws2_32` imports would be a network
    // path `modules::net` never sees).
    #[test]
    fn the_rpc_runtime_is_implemented_here() {
        let r = HleResolver::new(HostPolicy::none());
        for call in [
            "UuidCreate",
            "UuidCreateSequential",
            "UuidFromStringA",
            "UuidFromStringW",
            "UuidToStringA",
            "UuidToStringW",
            "RpcStringFreeA",
            "RpcStringFreeW",
        ] {
            assert_eq!(
                r.classify("rpcrt4.dll", &name(call)),
                Some(Provenance::Hle),
                "{call}"
            );
        }
        // A call we do not implement is not passed to the host either.
        assert_eq!(r.classify("rpcrt4.dll", &name("RpcServerRegisterIf")), None);
    }
}
