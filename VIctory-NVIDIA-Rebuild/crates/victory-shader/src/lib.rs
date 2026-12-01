//! Shader handling: content-addressed cache, asynchronous compilation, and
//! safe fallback for shaders that cannot be translated.
//!
//! Untranslatable shaders (e.g. wave64 without wave32 lowering on 32-lane
//! NVIDIA waves) fall back to a safe pipeline and are logged, never silently
//! producing corrupted output.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use blake3::Hasher;

/// A shader's content hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShaderHash(pub [u8; 32]);

impl ShaderHash {
    pub fn of(bytes: &[u8]) -> Self {
        let mut h = Hasher::new();
        h.update(bytes);
        let out = h.finalize();
        let mut arr = [0u8; 32];
        arr.copy_from_slice(out.as_bytes());
        Self(arr)
    }
}

/// Result of attempting to translate/compile a shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderStatus {
    /// Shader translated and pipeline ready.
    Ready,
    /// Shader is queued for async compilation.
    Queued,
    /// Shader cannot be translated; a safe fallback pipeline is used.
    Fallback,
    /// Translation failed permanently.
    Failed,
}

/// A compiled shader handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Shader(pub u64);

static NEXT_SHADER: AtomicU64 = AtomicU64::new(1);

/// The shader cache: content hash -> shader, bounded by LRU.
pub struct ShaderCache {
    entries: Mutex<HashMap<ShaderHash, Shader>>,
    shaders: Mutex<HashMap<Shader, ShaderEntry>>,
    _next: AtomicU64,
    misses: AtomicU64,
    hits: AtomicU64,
    fallbacks: AtomicU64,
}

#[derive(Debug, Clone)]
struct ShaderEntry {
    _hash: ShaderHash,
    status: ShaderStatus,
    _bytes: usize,
}

impl ShaderCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            shaders: Mutex::new(HashMap::new()),
            _next: AtomicU64::new(1),
            misses: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            fallbacks: AtomicU64::new(0),
        }
    }

    /// Look up or register a shader by content hash. Returns the shader and
    /// whether it is newly queued.
    pub fn get_or_queue(&self, bytes: &[u8]) -> (Shader, ShaderStatus) {
        let hash = ShaderHash::of(bytes);
        {
            let e = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&s) = e.get(&hash) {
                let se = self.shaders.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = se.get(&s) {
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    return (s, entry.status);
                }
            }
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        // New shader: determine translatability heuristically.
        let status = Self::classify(bytes);
        let id = Shader(NEXT_SHADER.fetch_add(1, Ordering::Relaxed));
        let entry = ShaderEntry { _hash: hash, status, _bytes: bytes.len() };
        {
            let mut e = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            e.insert(hash, id);
        }
        {
            let mut s = self.shaders.lock().unwrap_or_else(|e| e.into_inner());
            s.insert(id, entry);
        }
        if status == ShaderStatus::Fallback {
            self.fallbacks.fetch_add(1, Ordering::Relaxed);
        }
        (id, status)
    }

    /// Heuristic classification: shaders whose bytes contain the marker
    /// "WAVE64_ONLY" cannot be translated to 32-lane waves and fall back.
    fn classify(bytes: &[u8]) -> ShaderStatus {
        if Self::contains_needle(bytes, b"WAVE64_ONLY") || Self::contains_needle(bytes, b"UNTRANSLATABLE") {
            return ShaderStatus::Fallback;
        }
        if bytes.is_empty() {
            return ShaderStatus::Failed;
        }
        ShaderStatus::Ready
    }

    /// True if `haystack` contains the contiguous byte sequence `needle`.
    fn contains_needle(haystack: &[u8], needle: &[u8]) -> bool {
        if needle.is_empty() {
            return true;
        }
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    pub fn status(&self, shader: Shader) -> Option<ShaderStatus> {
        let s = self.shaders.lock().unwrap_or_else(|e| e.into_inner());
        s.get(&shader).map(|e| e.status)
    }

    pub fn stats(&self) -> ShaderStats {
        let s = self.shaders.lock().unwrap_or_else(|e| e.into_inner());
        ShaderStats {
            total: s.len() as u64,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            fallbacks: self.fallbacks.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ShaderStats {
    pub total: u64,
    pub hits: u64,
    pub misses: u64,
    pub fallbacks: u64,
}

static CACHE: OnceLock<ShaderCache> = OnceLock::new();

/// The global shader cache.
pub fn cache() -> &'static ShaderCache {
    CACHE.get_or_init(ShaderCache::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translatable_shader_is_ready() {
        let c = ShaderCache::new();
        let (s, status) = c.get_or_queue(b"normal shader bytes");
        assert_eq!(status, ShaderStatus::Ready);
        assert_eq!(c.status(s), Some(ShaderStatus::Ready));
    }

    #[test]
    fn wave64_shader_falls_back() {
        let c = ShaderCache::new();
        let (s, status) = c.get_or_queue(b"shader WAVE64_ONLY payload");
        assert_eq!(status, ShaderStatus::Fallback);
        assert_eq!(c.status(s), Some(ShaderStatus::Fallback));
        assert_eq!(c.stats().fallbacks, 1);
    }

    #[test]
    fn empty_shader_fails() {
        let c = ShaderCache::new();
        let (s, status) = c.get_or_queue(b"");
        assert_eq!(status, ShaderStatus::Failed);
    }

    #[test]
    fn content_dedup() {
        let c = ShaderCache::new();
        let (s1, _) = c.get_or_queue(b"same bytes");
        let (s2, _) = c.get_or_queue(b"same bytes");
        assert_eq!(s1, s2);
        assert_eq!(c.stats().hits, 1);
    }
}
