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
            "VICTORY_MESH_RECORD_AT_SOURCE",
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
            // The guard's two parts of issue #166: only when off, as the others.
            if !victory_shader::emit::hw_rt_tmin_clamp() {
                bytes.extend_from_slice(b"VICTORY_HWRT_TMIN_CLAMP=0\0");
            }
            if !victory_shader::emit::hw_rt_ray_finite() {
                bytes.extend_from_slice(b"VICTORY_HWRT_RAY_FINITE=0\0");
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
        // Immediate sampler handles made once in the entry block (`VICTORY_SAMPLER_ONCE`, on):
        // only when off, so the default's translations keep their key.
        if !victory_shader::emit::sampler_once() {
            bytes.extend_from_slice(b"VICTORY_SAMPLER_ONCE=0\0");
        }
        // A console wave64 compute program's last try on a host whose waves are the console's
        // (`VICTORY_WAVE64_RETRY`, on; issue #181): only when off, so the default's
        // translations keep their key.
        if !victory_shader::emit::wave64_retry() {
            bytes.extend_from_slice(b"VICTORY_WAVE64_RETRY=0\0");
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
    for value in victory_shader::emit::host_settings() {
        hash.update(&value.to_le_bytes());
    }
    // Float arithmetic written with the `fast` flags (`VICTORY_FAST_FP`, on, on an AMD RDNA
    // host): only when written without, so the default's translations keep their key. With
    // the host's settings: the host's kind is part of it.
    if !victory_shader::emit::fast_fp() {
        hash.update(b"VICTORY_FAST_FP=0\0");
    }
    *hash.finalize().as_bytes()
}

/// What tells one set of translations from another ([`build`]).
pub(crate) fn translation() -> [u8; 32] {
    build()
}

/// Puts the translation of `container` into the cache before any title asks
/// for it (`victory shaders`): whether it was there already, or why it does
/// not translate. The host is opened first, as a run does: what the card
/// can do decides the form of some programs.
///
/// `VICTORY_QUAD_MASK_ALL=1`: a pixel program's quad mask variant too
/// ([`host_shader_quad_masked`]; a run makes it only for a draw under a quad
/// sample mask), whose failure is said as this one's: how many of the
/// archive's pixel programs have a variant (issue #148).
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    let _ = crate::host::host();
    let misses = MISSES.load(Ordering::Relaxed);
    let translate = |c: &[u8]| victory_shader::emit::translate(c).map_err(|e| e.to_string());
    match CACHE.get() {
        Some(cache) => cached_by(cache, &build(), SOURCE, container, translate, CacheUse::Precompile)?,
        None => translate(container)?,
    };
    if quad_mask_all() && is_pixel(container) {
        let translate = |c: &[u8]| victory_shader::emit::translate_quad_masked(c).map_err(|e| e.to_string());
        match CACHE.get() {
            Some(cache) => cached_by_id(cache, QUAD_MASKED, &build(), SOURCE, container, translate, CacheUse::Precompile),
            None => translate(container),
        }
        .map_err(|e| format!("quad mask variant: {e}"))?;
    }
    // (Counts other threads' misses too: the caller only adds them up.)
    Ok(MISSES.load(Ordering::Relaxed) == misses)
}

/// `VICTORY_QUAD_MASK_ALL=1` ([`precompile`]): on only at `1`, read once.
fn quad_mask_all() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_QUAD_MASK_ALL").is_some_and(|v| v == "1"))
}

/// Whether `container` holds a console pixel program.
fn is_pixel(container: &[u8]) -> bool {
    use victory_shader::{Container, FourCC};
    let Ok(c) = Container::parse(container) else {
        return false;
    };
    c.part(FourCC::DXIL)
        .or(c.part(FourCC::ACCC))
        .and_then(|part| victory_shader::native_programs(part.data).ok())
        .is_some_and(|programs| programs.iter().any(|p| p.stage == HwStage::Ps))
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| victory_shader::emit::translate(c).map_err(|e| e.to_string());
    match CACHE.get() {
        Some(cache) => cached(cache, &build(), container, translate, refresh_in_runs()),
        None => translate(container),
    }
}

/// The quad mask variant of a pixel program's translation
/// (`victory_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own (converter `shader-quad-mask.dxil`), beside the
/// program's translation, whose key it leaves as it was.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    let translate = |c: &[u8]| victory_shader::emit::translate_quad_masked(c).map_err(|e| e.to_string());
    match CACHE.get() {
        Some(cache) => cached_by_id(
            cache,
            QUAD_MASKED,
            &build(),
            SOURCE,
            container,
            translate,
            CacheUse::Run { refresh: refresh_in_runs() },
        ),
        None => translate(container),
    }
}

/// The converter ids of the cache's entries: a program's translation, and its
/// quad mask variant's ([`host_shader_quad_masked`]).
const PLAIN: &str = "shader.dxil";
const QUAD_MASKED: &str = "shader-quad-mask.dxil";

/// The cache entry's converter: the build and the container in, the
/// encoded translation out. Keep the translated shader until the cache publishes the entry.
struct Translate<'a, F> {
    /// Its id ([`PLAIN`], [`QUAD_MASKED`]): part of the entry's key.
    id: &'static str,
    translate: F,
    /// The build of the translator, written into the entry.
    source: &'a str,
    translated: OnceLock<HostShader>,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<'_, F> {
    fn id(&self) -> &'static str {
        self.id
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
    cached_by_id(cache, PLAIN, build, source, container, translate, usage)
}

/// [`cached_by`] for the entries of converter `id`.
fn cached_by_id(
    cache: &Cache,
    id: &'static str,
    build: &[u8; 32],
    source: &str,
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
    usage: CacheUse,
) -> Result<HostShader, String> {
    let input = [&build[..], container].concat();
    let mut converter = Translate {
        id,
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
    out
}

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
    if !r.0.is_empty() {
        let n = r.word()? as usize;
        if n == 0 {
            return None;
        }
        for _ in 0..n {
            tlas_srvs.push((u8::try_from(r.word()?).ok()?, u8::try_from(r.word()?).ok()?, r.word()?));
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
        let converter = Translate { id: PLAIN, translate, source: SOURCE, translated: OnceLock::new() };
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

    /// A program's quad mask variant has an entry of its own: the plain
    /// translation is not served for it, nor it for the plain one, and both
    /// stay (issue #148).
    #[test]
    fn the_quad_mask_variant_has_an_entry_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [12u8; 32];
        let container = b"a pixel program".as_slice();
        let mut variant = shader();
        variant.dxil = b"DXBC of the variant".to_vec();
        let usage = CacheUse::Run { refresh: false };
        let plain = |_: &[u8]| Ok(shader());
        let masked = |_: &[u8]| Ok(variant.clone());
        assert_eq!(cached_by_id(&cache, PLAIN, &build, SOURCE, container, plain, usage), Ok(shader()));
        assert_eq!(cached_by_id(&cache, QUAD_MASKED, &build, SOURCE, container, masked, usage), Ok(variant.clone()));
        assert_eq!(walk(dir.path()).len(), 2);
        // From disk now: a translation that fails proves no translation ran.
        let none = |_: &[u8]| Err::<HostShader, _>("not translated again".to_owned());
        assert_eq!(cached_by_id(&cache, PLAIN, &build, SOURCE, container, none, usage), Ok(shader()));
        assert_eq!(cached_by_id(&cache, QUAD_MASKED, &build, SOURCE, container, none, usage), Ok(variant));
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
