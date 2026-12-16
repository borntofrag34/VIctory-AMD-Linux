//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator's
//! version ([`victory_shader::TRANSLATOR_VERSION`]) and by its settings.
//! A rebuild that leaves the version keeps every translation: the store
//! grows by the shaders a change made translate, not by a whole new set
//! each build (16 GB of sets of earlier builds had piled up when the key
//! was the translator's source). Entries go through `victory-pipeline`'s
//! content-addressed cache, which writes them atomically; an entry that
//! does not read back is translated again. A running title can use a fresh
//! translation even if the cache cannot publish it.
//!
//! Each entry also names the build of the translator that made it (the
//! BLAKE3 of its sources, `build.rs`). One of an earlier build is served
//! as it is, and counted; `victory shaders` ([`precompile`]) translates it
//! again, keeps the new one and says how many came out different (then
//! the version should have been bumped). `VICTORY_SHADER_FRESH=1` does the
//! same in a run; `VICTORY_SHADER_KEY=source` keys by the translator's
//! source as before (a separate set for each build).
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too, and [`FORMAT`] bumped.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The encoding of entries ([`encode`]), part of the key. (0x4c00_0003:
/// the Linux tree's, with #927's half views.)
const FORMAT: u32 = 0x4c00_0003;

use victory_pipeline::{Cache, Converter};
use victory_shader::emit::{HostShader, StaticSampler, UserData};
use victory_shader::resource::RootIndexedView;
use victory_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
/// Hits on entries an earlier build of the translator made (served as they
/// are, or when refreshing translated again); of those translated again,
/// how many came out different.
static STALE: AtomicU64 = AtomicU64::new(0);
static REFRESHED: AtomicU64 = AtomicU64::new(0);
static CHANGED: AtomicU64 = AtomicU64::new(0);

/// The build of the translator (the BLAKE3 of its sources, `build.rs`).
const SOURCE: &str = env!("VICTORY_TRANSLATOR");

/// How cached translations are keyed (`VICTORY_SHADER_KEY`).
fn keyed_by_source() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_SHADER_KEY").is_ok_and(|v| v == "source"))
}

/// Whether a run translates entries of an earlier build again
/// (`VICTORY_SHADER_FRESH=1`; [`precompile`] always does).
fn refresh_in_runs() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHADER_FRESH").is_some_and(|v| v == "1"))
}

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "no shader cache"),
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// Since the start: entries of an earlier build of the translator met,
/// those of them translated again, and those that came out different.
pub fn stale_counts() -> (u64, u64, u64) {
    (STALE.load(Ordering::Relaxed), REFRESHED.load(Ordering::Relaxed), CHANGED.load(Ordering::Relaxed))
}

/// What identifies a translation beside its container: the translator's
/// version (or with `VICTORY_SHADER_KEY=source` its sources), the form of
/// entries, the settings it runs with, and what it was told of the host.
/// Not our executable: a rebuild of anything else used to translate every
/// shader again.
fn build() -> [u8; 32] {
    build_for(words_translated())
}

/// `VICTORY_LIST_WORDS_SHADOW=1` (diagnostics builds; off; issue #148): the shaders are made from
/// their translations without list words, as with `VICTORY_LIST_WORDS` off, and read their tables
/// as without it; their translations with the words are made too, for the entries they name, and
/// at each bind the host makes those entries' words as `VICTORY_LIST_WORDS=1` does and compares
/// each with the slot the shader reads (`draw::index_tables`, `State::word_shadow`). Safe for the
/// card: no shader reads a word. Not with `VICTORY_LIST_WORDS=1`.
pub(crate) fn list_words_shadow() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(feature = "diagnostics")
            && !victory_shader::emit::list_words()
            && std::env::var("VICTORY_LIST_WORDS_SHADOW").is_ok_and(|v| v.trim() == "1")
    })
}

/// Whether shaders are translated with list words: `VICTORY_LIST_WORDS=1`, or its shadow
/// ([`list_words_shadow`]), which makes pipelines of their translations without them.
fn words_translated() -> bool {
    victory_shader::emit::list_words() || list_words_shadow()
}

/// In the key of translations whose table entries are read at fixed places
/// (`VICTORY_LIST_WORDS=1`, `VICTORY_LISTS_SIGNATURE=K`): the entry of a scalar load counted
/// once since 2026-12-16 (it was the load's offset twice: list words named the wrong views and
/// the card hung, run pbe1-cnt). Translations made before do not come back.
const ENTRIES_ONCE: &[u8] = b"table entries counted once\0";

/// [`build`] with list words (`VICTORY_LIST_WORDS=1`, `victory_shader::emit::list_words`; off)
/// asked for or not: `false` gives the key of the translations made without them, which a
/// pipeline whose root signature cannot hold a stage's words reads that stage from
/// ([`host_shader_without_words`]).
fn build_for(words: bool) -> [u8; 32] {
    // The view heap's null slot differs by host GPU: a translation cached
    // without the clamp must not be served (`host_settings` below).
    crate::descriptor::host::probe_view_limit();
    static FIXED: OnceLock<Vec<u8>> = OnceLock::new();
    let fixed = FIXED.get_or_init(|| {
        let limit = victory_shader::emit::loop_limit();
        if limit != victory_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::warn!(
                limit,
                "VICTORY_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut bytes = if keyed_by_source() {
            SOURCE.as_bytes().to_vec()
        } else {
            format!("version {}", victory_shader::TRANSLATOR_VERSION).into_bytes()
        };
        bytes.extend_from_slice(&FORMAT.to_le_bytes());
        bytes.extend_from_slice(&limit.to_le_bytes());
        // Which group barriers wait is part of the translation too.
        bytes.push(victory_shader::emit::group_sync());
        // So are the switches that pick the form of a wave64 program:
        // without them here a run with `VICTORY_WAVE_WIDE=0` was
        // served the translations an earlier run of the same
        // executable had cached with the switch unset.
        for name in [
            "VICTORY_WAVE_WIDE",
            "VICTORY_WAVE_DEEP_SKIPS",
            "VICTORY_WAVE_OWN_BITS",
            "VICTORY_WAVE_LOCAL",
            "VICTORY_LDS_FLAGS",
            "VICTORY_F16_NEAREST",
            "VICTORY_HELPER_OWN",
            "VICTORY_FIRSTLANE_OWN",
            "VICTORY_FIRST_HALF",
            "VICTORY_STRICT_JOINS",
            "VICTORY_MESH_OUTPUT_STRICT",
            "VICTORY_BVH_FENCES",
            "VICTORY_BVH_BOUNDS",
            "VICTORY_NAN_SCRUB",
        ] {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(b'=');
            if let Some(value) = std::env::var_os(name) {
                bytes.extend_from_slice(value.as_encoded_bytes());
            }
            bytes.push(0);
        }
        // Only when on, so the translations cached with it off keep their key.
        if victory_shader::emit::legacy_fused() {
            bytes.extend_from_slice(b"VICTORY_LEGACY_FUSED=1\0");
        }
        // The same for the trace programs' loops as host ray queries (`VICTORY_HWRT=1`).
        if victory_shader::emit::hw_rt() {
            bytes.extend_from_slice(b"VICTORY_HWRT=1\0");
            if !victory_shader::emit::hw_rt_ray_guard() {
                bytes.extend_from_slice(b"VICTORY_HWRT_RAY_GUARD=0\0");
            }
            if victory_shader::emit::hw_rt_opaque() {
                bytes.extend_from_slice(b"VICTORY_HWRT_OPAQUE=1\0");
            }
            if !victory_shader::emit::rq_getters() {
                bytes.extend_from_slice(b"VICTORY_RQ_GETTERS=0\0");
            }
            let left = victory_shader::emit::hw_rt_leave();
            if !left.is_empty() {
                bytes.extend_from_slice(format!("VICTORY_HWRT_LEAVE={}\0", left.join(",")).as_bytes());
            }
        }
        // The integer quotient of normalized codes (`VICTORY_NORM_SPLIT=0`; the split is on):
        // only when off, so the translations of the default keep their key.
        if !victory_shader::emit::norm_split() {
            bytes.extend_from_slice(b"VICTORY_NORM_SPLIT=0\0");
        }
        // The same for a pixel program's kill as a discard (`VICTORY_KILL_CONTINUE=1`): unset
        // and `=0` are one set of translations.
        if victory_shader::emit::kill_continue() {
            bytes.extend_from_slice(b"VICTORY_KILL_CONTINUE=1\0");
        }
        // Interpolation pairs kept in hardware where a first half's register is only
        // overwritten (`VICTORY_INTERP_PAIRS`, on): only when off, so the default's
        // translations keep their key.
        if !victory_shader::io::interp_pairs() {
            bytes.extend_from_slice(b"VICTORY_INTERP_PAIRS=0\0");
        }
        // Mesh programs' own counts (`VICTORY_MESH_EXACT`, on): only when not on, so
        // that `=0` and `verify` are sets of their own.
        let mesh_exact = victory_shader::emit::mesh_exact_setting().0;
        if mesh_exact != victory_shader::emit::MeshExact::Live {
            let set = format!("VICTORY_MESH_EXACT={}\0", mesh_exact.name());
            bytes.extend_from_slice(set.as_bytes());
        }
        // And which clean-up passes ran over the translated code.
        bytes.extend_from_slice(&victory_shader::emit::shader_opt().to_le_bytes());
        // Renderer port 5 (`VICTORY_PORT_CBV=1`): constant buffers read as raw
        // bytes. Only when on, so the translations cached without it keep
        // their key.
        if victory_shader::emit::constants_raw() {
            bytes.extend_from_slice(b"VICTORY_PORT_CBV=1");
        }
        // Compute programs' tables read as lists (`VICTORY_INDEX_TABLES=compute`, issue #148;
        // off): only when on, so the default's translations keep their key.
        if victory_shader::emit::index_tables() && !index_tables_unkeyed() {
            bytes.extend_from_slice(b"VICTORY_INDEX_TABLES=compute\0");
            // Their reads of the lists as one value (on): only when off.
            if !victory_shader::emit::lists_fixed() {
                bytes.extend_from_slice(b"VICTORY_LISTS_FIXED=0\0");
            }
            // The probe of the lists' read (diagnostics; off): only when on.
            match victory_shader::emit::lists_probe_mode() {
                0 => {}
                1 => bytes.extend_from_slice(b"VICTORY_LISTS_PROBE=1\0"),
                _ => bytes.extend_from_slice(b"VICTORY_LISTS_PROBE=2\0"),
            }
        }
        // List words as K root constants (`VICTORY_LISTS_SIGNATURE=K`, diagnostics; off):
        // only when on.
        let k = victory_shader::emit::lists_consts();
        if k > 0 {
            bytes.extend_from_slice(format!("VICTORY_LISTS_SIGNATURE={k}\0").as_bytes());
            bytes.extend_from_slice(ENTRIES_ONCE);
            // The graphics stages read them too (`VICTORY_LISTS_GRAPHICS=1`).
            if victory_shader::emit::lists_graphics() {
                bytes.extend_from_slice(b"VICTORY_LISTS_GRAPHICS=1\0");
            }
        }
        // One latch a loop where lanes are read (`VICTORY_SINGLE_LATCH`, on
        // under Wine). Only when on, likewise: Windows keeps its key.
        match victory_shader::emit::single_latch() {
            0 => {}
            stages => bytes.extend_from_slice(format!("VICTORY_SINGLE_LATCH={stages}").as_bytes()),
        }
        bytes
    });
    let mut hash = blake3::Hasher::new();
    hash.update(fixed);
    // List words (`VICTORY_LIST_WORDS=1`; off): only when on, so the default keeps its key.
    if words {
        hash.update(b"VICTORY_LIST_WORDS=1\0");
        hash.update(ENTRIES_ONCE);
    }
    for value in victory_shader::emit::host_settings() {
        hash.update(&value.to_le_bytes());
    }
    *hash.finalize().as_bytes()
}

/// What tells one set of translations from another ([`build`]).
pub(crate) fn translation() -> [u8; 32] {
    build()
}

/// `VICTORY_INDEX_TABLES_UNKEYED=1` (diagnostics builds; for an archive count
/// only, `agent-count.sh`, over a cache of its own): `VICTORY_INDEX_TABLES`
/// stays out of the key, so a count over a cache made with it off translates
/// every program again and says how many came out different with it on. Never
/// in a run: the cache would serve one form for the other.
fn index_tables_unkeyed() -> bool {
    #[cfg(feature = "diagnostics")]
    {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_INDEX_TABLES_UNKEYED").is_some_and(|v| v == "1"))
    }
    #[cfg(not(feature = "diagnostics"))]
    false
}

/// Translates `container`, its tables of views read as lists
/// (`victory_shader::emit::SLOT_TABLES`) when `VICTORY_INDEX_TABLES` is on and
/// it is not one of [`kept_from_lists`].
fn translate_one(container: &[u8]) -> Result<HostShader, victory_shader::ShaderError> {
    translate_with(container, words_translated())
}

/// [`translate_one`] with list words (`VICTORY_LIST_WORDS=1`) asked for or not (`words`): never
/// for the programs whose tables the host reads by heap slot itself ([`kept_from_lists`]).
fn translate_with(container: &[u8], words: bool) -> Result<HostShader, victory_shader::ShaderError> {
    let lists = victory_shader::emit::index_tables() && !kept_from_lists(container);
    let words = words && !kept_from_lists(container);
    let translate = || {
        victory_shader::emit::with_list_words(words, || {
            victory_shader::emit::with_index_lists(lists, || victory_shader::emit::translate(container))
        })
    };
    if !lists_sizes() {
        return translate();
    }
    let (out, reads) = victory_shader::emit::with_list_reads(translate);
    if !reads.is_empty() {
        let stage = out.as_ref().map_or_else(|_| "refused".to_owned(), |s| format!("{:?}", s.stage));
        log_list_reads(container, lists, &stage, &reads);
    }
    if words && let Ok(s) = &out {
        // The words the program reads (0: its tables as without them).
        let hash = blake3::hash(container).to_hex()[..16].to_owned();
        tracing::info!(
            "list words (VICTORY_LIST_WORDS, VICTORY_LISTS_SIZES): {hash} stage={:?} words={} {:?}",
            s.stage,
            s.list_words.len(),
            s.list_words
        );
    }
    out
}

/// The translation of `container` without list words, from the cache when there is one (under
/// the key of a build without them): for a stage whose words do not fit its pipeline's root
/// signature (`pipeline::host`).
pub(crate) fn host_shader_without_words(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| translate_with(c, false).map_err(|e| e.to_string());
    match CACHE.get() {
        Some(cache) => cached(cache, &build_for(false), container, translate, refresh_in_runs()),
        None => translate(container),
    }
}

/// `VICTORY_LISTS_SIZES=1` (diagnostics; off; issue #148): a line for each compute program
/// (with `VICTORY_LISTS_GRAPHICS=1` each program) translated that reads tables of views, with
/// what it reads of each ([`log_list_reads`]); in a run, every bind's tables go through
/// `draw::index_tables` (made as without it), which counts each program's binds, tables made
/// afresh and the time they took.
pub(crate) fn lists_sizes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_LISTS_SIZES").is_ok_and(|v| v.trim() == "1"))
}

/// See [`lists_sizes`]: the program's hash (as runs name it), whether it reads its tables as
/// lists, its stage, then for each table of views (its root parameter) the entries the code
/// fixes, counted once, each with what it is read as (`r` raw buffer, `s` structured buffer,
/// `b` typed buffer, `c` constant buffer, `t` texture, `u` the same as UAVs, `o` another
/// kind, `a` a view's address or stride; several letters: read so in several places), and the
/// reads of entries picked at run time.
fn log_list_reads(container: &[u8], lists: bool, stage: &str, reads: &[victory_shader::emit::ListRead]) {
    let hash = blake3::hash(container).to_hex()[..16].to_owned();
    let letter = |kind: u16| -> char {
        let uav = kind & 0x1000 != 0;
        let c = match kind & 0xFF {
            0 => 'a',
            11 => 'r',
            12 => 's',
            10 => 'b',
            13 => 'c',
            1..=9 => 't',
            _ => 'o',
        };
        if uav && c != 'a' && c != 'c' { c.to_ascii_uppercase() } else { c }
    };
    let mut slots: Vec<u8> = reads.iter().map(|r| r.0).collect();
    slots.sort_unstable();
    slots.dedup();
    let mut tables = String::new();
    let (mut fixed_total, mut picked_tables) = (0usize, 0usize);
    for slot in slots {
        let mut fixed: Vec<u32> = reads.iter().filter(|r| r.0 == slot).filter_map(|r| r.1.map(|b| b / 32)).collect();
        fixed.sort_unstable();
        fixed.dedup();
        let picked = reads.iter().filter(|r| r.0 == slot && r.1.is_none()).count();
        fixed_total += fixed.len();
        picked_tables += usize::from(picked > 0);
        let list: Vec<String> = fixed
            .iter()
            .map(|&e| {
                let mut kinds: Vec<char> = reads
                    .iter()
                    .filter(|r| r.0 == slot && r.1.map(|b| b / 32) == Some(e))
                    .map(|r| letter(r.2))
                    .collect();
                kinds.sort_unstable();
                kinds.dedup();
                format!("{e}{}", kinds.into_iter().collect::<String>())
            })
            .collect();
        let mut picked_kinds: Vec<char> =
            reads.iter().filter(|r| r.0 == slot && r.1.is_none()).map(|r| letter(r.2)).collect();
        picked_kinds.sort_unstable();
        picked_kinds.dedup();
        tables.push_str(&format!(
            " s{slot}:[{}]p{picked}{}",
            list.join(","),
            picked_kinds.into_iter().collect::<String>()
        ));
    }
    tracing::info!(
        "list reads (VICTORY_LISTS_SIZES): {hash} lists={lists} stage={stage} fixed={fixed_total} picked_tables={picked_tables}{tables}"
    );
}

/// The programs whose tables the host reads by heap slot itself (the ambient
/// stand-ins, `crate::ambient`, and the light probes', `crate::lightprobe`,
/// the lux one whatever its switch): their tables stay tables of the heap.
/// By name, so the choice is the container's alone (the cache's key holds).
fn kept_from_lists(container: &[u8]) -> bool {
    const LUX: &[u8] = b"ComputeLuxCompressionInfo";
    crate::ambient::role(container).is_some()
        || crate::lightprobe::role(container).is_some()
        || container.windows(LUX.len()).any(|w| w == LUX)
}

/// Puts the translation of `container` into the cache before any title asks
/// for it (`victory shaders`): whether it was there already, or why it does
/// not translate. The host is opened first, as a run does: what the card
/// can do decides the form of some programs.
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    let _ = crate::host::host();
    let misses = MISSES.load(Ordering::Relaxed);
    let translate = |c: &[u8]| translate_one(c).map_err(|e| e.to_string());
    match CACHE.get() {
        Some(cache) => cached_by(cache, &build(), SOURCE, container, translate, CacheUse::Precompile)?,
        None => translate(container)?,
    };
    // (Counts other threads' misses too: the caller only adds them up.)
    Ok(MISSES.load(Ordering::Relaxed) == misses)
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| translate_one(c).map_err(|e| e.to_string());
    match CACHE.get() {
        Some(cache) => cached(cache, &build(), container, translate, refresh_in_runs()),
        None => translate(container),
    }
}

/// The cache entry's converter: the build and the container in, the
/// encoded translation out. Keep the translated shader until the cache publishes the entry.
struct Translate<'a, F> {
    translate: F,
    /// The build of the translator, written into the entry.
    source: &'a str,
    translated: OnceLock<HostShader>,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<'_, F> {
    fn id(&self) -> &'static str {
        "shader.dxil"
    }
    fn version(&self) -> u32 {
        // The build fingerprint in the input does the versioning.
        1
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        let shader = (self.translate)(&input[32..]).map_err(anyhow::Error::msg)?;
        let bytes = encode(&shader, self.source);
        let _ = self.translated.set(shader);
        Ok(bytes)
    }
}

/// `refresh`: an entry an earlier build of the translator made is
/// translated again (and replaced) rather than served.
fn cached(
    cache: &Cache,
    build: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
    refresh: bool,
) -> Result<HostShader, String> {
    cached_by(cache, build, SOURCE, container, translate, CacheUse::Run { refresh })
}

#[derive(Clone, Copy)]
enum CacheUse {
    Run { refresh: bool },
    Precompile,
}

/// [`cached`] with the build of the translator given (`source`).
fn cached_by(
    cache: &Cache,
    build: &[u8; 32],
    source: &str,
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
    usage: CacheUse,
) -> Result<HostShader, String> {
    let input = [&build[..], container].concat();
    let mut converter = Translate {
        translate,
        source,
        translated: OnceLock::new(),
    };
    let mut old: Option<HostShader> = None;
    for _ in 0..3 {
        let path = match cache.get_or_convert(&converter, &input) {
            Ok(path) => path,
            Err(error) => {
                if matches!(usage, CacheUse::Run { .. }) && let Some(shader) = converter.translated.take() {
                    static WARNED: std::sync::Once = std::sync::Once::new();
                    WARNED.call_once(|| {
                        tracing::warn!(%error, "shader cache write failed; using the translation in memory");
                    });
                    MISSES.fetch_add(1, Ordering::Relaxed);
                    return Ok(shader);
                }
                return Err(format!("{error:#}"));
            }
        };
        let translated = converter.translated.take();
        let ran = translated.is_some();
        let entry = translated.map(|shader| (shader, false)).or_else(|| {
            let (shader, made_by) = decode(&std::fs::read(&path).ok()?)?;
            Some((shader, made_by != source.as_bytes()))
        });
        if let Some((shader, stale)) = entry {
            if stale {
                STALE.fetch_add(1, Ordering::Relaxed);
                if !matches!(usage, CacheUse::Run { refresh: false }) && old.is_none() {
                    // Translated again in its place; what came out before
                    // is what the new one is compared with.
                    tracing::debug!(path = %path.display(), "shader cache entry of an earlier translator; translating again");
                    old = Some(shader);
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Ordering::Relaxed) {
                    tracing::info!("shader translations of an earlier build of the translator (same version) are served; `victory shaders` translates them again");
                }
            }
            if let Some(old) = old.take() {
                REFRESHED.fetch_add(1, Ordering::Relaxed);
                if old != shader {
                    CHANGED.fetch_add(1, Ordering::Relaxed);
                }
            }
            let (counter, what) = if ran {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(path = %path.display(), "shader {what}");
            return Ok(shader);
        }
        tracing::debug!(path = %path.display(), "unreadable shader cache entry; translating again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container)
}

const MAGIC: &[u8; 4] = b"VSL3";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists, after the build of the
/// translator that made the entry (`source`, length-prefixed).
fn encode(s: &HostShader, source: &str) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    word(&mut out, source.len() as u32);
    out.extend(source.as_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    // Only with lifted ray queries (`VICTORY_HWRT=1`): an entry without is as it was before them.
    if !s.tlas_srvs.is_empty() {
        word(&mut out, s.tlas_srvs.len() as u32);
        for &(tlas_slot, table_slot, dword) in &s.tlas_srvs {
            word(&mut out, u32::from(tlas_slot));
            word(&mut out, u32::from(table_slot));
            word(&mut out, dword);
        }
    }
    // Only with list words (`VICTORY_LIST_WORDS=1`), after a tag no count of the part before
    // can be: an entry without is as it was before them.
    if !s.list_words.is_empty() {
        word(&mut out, LIST_WORDS_TAG);
        word(&mut out, s.list_words.len() as u32);
        for &(slot, entry) in &s.list_words {
            word(&mut out, u32::from(slot));
            word(&mut out, entry);
        }
    }
    out
}

/// What starts the list words' part of an entry ([`encode`]): more structure views than any
/// program has.
const LIST_WORDS_TAG: u32 = 0x5744_4c4c;

/// The shader and the build of the translator that made it.
fn decode(bytes: &[u8]) -> Option<(HostShader, Vec<u8>)> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let made_by = r.list()?;
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let mut tlas_srvs = Vec::new();
    let tag_next = |r: &Reader| r.0.get(..4).is_some_and(|w| w == LIST_WORDS_TAG.to_le_bytes());
    if !r.0.is_empty() && !tag_next(&r) {
        let n = r.word()? as usize;
        if n == 0 {
            return None;
        }
        for _ in 0..n {
            tlas_srvs.push((u8::try_from(r.word()?).ok()?, u8::try_from(r.word()?).ok()?, r.word()?));
        }
    }
    let mut list_words = Vec::new();
    if !r.0.is_empty() {
        if r.word()? != LIST_WORDS_TAG {
            return None;
        }
        let n = r.word()? as usize;
        if n == 0 || n > 64 {
            return None;
        }
        for _ in 0..n {
            list_words.push((u8::try_from(r.word()?).ok()?, r.word()?));
        }
    }
    r.0.is_empty().then_some((
        HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        tlas_srvs,
        list_words,
        },
        made_by,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![1],
            root_indexed_views: vec![RootIndexedView {
                table_slot: 1,
                constant_slot: 2,
                constant_dword: 3,
                byte_offset: 32,
                shift: 5,
            }],
            half_views: vec![(0, 8), (4, 0)],
            tlas_srvs: vec![(240, 1, 16)],
            list_words: Vec::new(),
        }
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(cached(&cache, &[8; 32], container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH2 broken").unwrap();
        }
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Failures are not stored.
        let fail = |_: &[u8]| Err::<HostShader, _>("unsupported".to_owned());
        assert!(cached(&cache, &build, b"other", fail, false).is_err());
    }

    /// List words (`VICTORY_LIST_WORDS=1`) come back, with structure views before them or
    /// without, and an entry without either reads as before.
    #[test]
    fn list_words_come_back_with_or_without_structure_views() {
        let mut both = shader();
        both.list_words = vec![(1, 0), (1, 3), (4, 11)];
        let mut words_only = both.clone();
        words_only.tlas_srvs.clear();
        let mut neither = shader();
        neither.tlas_srvs.clear();
        for s in [shader(), both, words_only, neither] {
            let bytes = encode(&s, SOURCE);
            let (back, made_by) = decode(&bytes).expect("decoded");
            assert_eq!(back, s);
            assert_eq!(made_by, SOURCE.as_bytes());
        }
        // An entry cut inside its words is a miss.
        let mut cut = shader();
        cut.list_words = vec![(1, 0), (1, 3)];
        let bytes = encode(&cut, SOURCE);
        assert!(decode(&bytes[..bytes.len() - 4]).is_none());
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    #[test]
    fn a_run_uses_its_translation_when_cache_publication_fails() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [11u8; 32];
        let container = b"generated cache input".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        let converter = Translate { translate, source: SOURCE, translated: OnceLock::new() };
        let input = [&build[..], container].concat();
        let key = victory_pipeline::CacheKey::new(&converter, &input);
        let blocked = cache.path_for(&key);
        // A file cannot be published over a directory, even as administrator.
        std::fs::create_dir_all(&blocked).unwrap();

        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        assert!(cached_by(&cache, &build, SOURCE, container, translate, CacheUse::Precompile).is_err());
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        assert!(blocked.is_dir());
        assert_eq!(std::fs::read_dir(blocked.parent().unwrap()).unwrap().count(), 1);

        std::fs::remove_dir(&blocked).unwrap();
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert!(blocked.is_file());
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let bytes = encode(&shader(), "made by");
        assert_eq!(decode(&bytes), Some((shader(), b"made by".to_vec())));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(b"VSH0"), None);
        // Entries of the encoding before the translator's build was in them.
        let mut v1 = bytes.clone();
        v1[3] = b'1';
        assert_eq!(decode(&v1), None);
    }

    /// An entry an earlier build of the translator made, under the same
    /// version: served as it is; when refreshing translated again in its
    /// place, and a different result counted.
    #[test]
    fn entries_of_an_earlier_translator_are_served_or_refreshed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [9u8; 32];
        let container = b"a container of an earlier build".as_slice();
        let runs = AtomicU64::new(0);
        let old = || {
            let mut s = shader();
            s.dxil = b"the old translation".to_vec();
            s
        };
        let first = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(old())
        };
        let run = CacheUse::Run { refresh: false };
        let refresh = CacheUse::Run { refresh: true };
        assert_eq!(cached_by(&cache, &build, "build a", container, first, run), Ok(old()));
        let now = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        let (stale, refreshed, changed) = stale_counts();
        // The next build, same version: the old translation, not translated.
        assert_eq!(cached_by(&cache, &build, "build b", container, now, run), Ok(old()));
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        // Refreshing: translated again and kept.
        assert_eq!(cached_by(&cache, &build, "build b", container, now, refresh), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        // Now the entry is this build's: served when refreshing too.
        assert_eq!(cached_by(&cache, &build, "build b", container, now, refresh), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        // (Other tests count too; these at least.)
        let (s, r, c) = stale_counts();
        assert!(s >= stale + 2 && r > refreshed && c > changed, "{s} {r} {c}");
    }
}
