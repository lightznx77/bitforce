# VIctory NVIDIA — Technical Audit (Original Implementation)

## Scope

Audited tree: `VIctory-NVIDIA-2026.11.30.03`, a Rust D3D12 compatibility layer
that runs an Xbox Series title natively on Windows (no CPU emulation). The title
image is mapped into the process, console imports are bound to HLE
implementations, D3D12.X calls become host D3D12, and RDNA2 shader binaries are
translated to PC DXIL.

Approx. line counts by crate (`.rs` source, excluding generated/golden tables):

| Crate | Role | Lines |
|-------|------|-------|
| `victory-gpu` | D3D12 objects, command path, host runtime | ~1.4M |
| `victory-shader` | GFX10 -> PC DXIL translator | ~160K |
| `victory-formats` | texture layouts, BCPack, XMA audio | ~280K |
| `victory-hle` | console API surface | ~90K |
| `victory-loader` | prepare/map/bind/start title | ~40K |
| `victory-core` | config, logging, policy | ~30K |
| `victory-game` | title-specific formats/hooks | ~18K |
| `victory-pipeline` | converter trait + content cache | ~8K |
| `victory-pe` | PE32+/COFF parsing | ~4K |
| `apps/victory` | CLI front end | ~70K |

Total audited: roughly 2.1M lines of source. `victory-gpu` alone is ~117K+ files
and the dominant subsystem (per AGENTS.md: "117K lines, the bulk").

## 1. Overall project architecture

Data flow (from docs/architecture.md):

```
game assets ─► victory-pipeline + victory-game (formats, shader) ─► cache_dir
game exe ─► victory-loader ─► title code (native x86-64) ─► victory-hle ─► host
                                                     │ D3D12.X              │ D3D12
                                                     ▼                    ▼
                                                victory-gpu ─► host D3D12
                                                     │ shaders at pipeline
                                                     ▼
                                                victory-shader ◄─► cache_dir
```

Crates call each other directly; process-wide state lives in `static`
`OnceLock`/`Mutex`/`RwLock` (`DEVICE`, `RETIRED`, `SHADER_HEAPS`). No async
runtime; named `std::thread`s (`victory-relay`, `victory-window`,
`victory-heap-sync`, `victory-pipelines-{i}`, `victory-list-{i}`).

### Strengths
- Clear crate separation; platform-level crates are reusable.
- Shader translated from bytes at pipeline creation (not files); warm-up only
  pre-fills the content-addressed cache.
- Deterministic content-addressed shader/pipeline cache (blake3).
- No async runtime; explicit threads reduce surprise suspension.

### Weaknesses
- `victory-gpu` is a monolith (~1.4M lines) with a single `Host` struct owning
  device, queue, window, submission, present (host.rs:41).
- Process-wide statics (`DEVICE`, `RETIRED`, `SHADER_HEAPS`) couple everything
  and impede testing and per-instance budgets.
- 482 distinct `VICTORY_*` env switches with no central registry; behaviour is
  scattered across the tree.
- `mimalloc` global allocator with a `Counting` diagnostics allocator gated
  behind `diagnostics` — allocation visibility is build-flag dependent, not
  always-on.

## 2. Execution flow

`victory run --execute` (`apps/victory/src/run.rs:106`):
1. CPU check (AVX2 required) → `Config::load` (env > `victory.toml` > defaults)
2. `streamline::Asked::from_env`
3. `victory_loader::prepare` (rewrites PE: clears `FORCE_INTEGRITY`,
   zeroes checksum, neuters TLS callback/import directory)
4. `load` (map via `LoadLibraryExW`) → `bind_imports` → `write_sites::apply_asked`
5. crash reporter → `spawn_main`

The title then runs natively; its D3D12.X calls reach `victory-gpu`, which
translates to host D3D12. Shader bytes are translated at pipeline creation.
Present path: `present_planes` → swap chain → Series-S two-plane compose →
Streamline proxy / plain → F3/F1 drawn onto back buffer (host.rs:10219).

### Weaknesses
- Submission path is serialized: every submission is prepared, sent, waited for,
  then copied back before the next is examined (host.rs doc: "every submission
  is waited for, so CPU and GPU never overlap unless `VICTORY_LATE_WAIT=1`").
- The submitting thread is "the wall" of a frame (findings.md: on one measured
  run, `preparing` was 161–375 ms of a 383–410 ms frame).
- Frame pacing ties the title's 30 ms interval to a single clock; the title's
  own limiter fights the layer's.

## 3. CPU workload distribution

- List calls: ~36,000/frame (up to 67,000 in chase scenes), ~230 ms of work
  spread over eight threads (findings.md).
- Descriptor records: 400,000 slots looked at, 40,000 mirrored/frame, mostly
  empty.
- Title bytes under shader writes compared: 16 MB/frame as dwords on a
  dedicated thread.
- Landing shader writes: merge of fetched title bytes.

### Weaknesses
- **Main-thread saturation**: the submitting thread serializes prepare → send →
  wait → copy-back. Everything else stalls behind it.
- **Oversubscription risk**: fixed thread counts (`pipelines-{i}`, `list-{i}`) 
  with no back-pressure when queues overload.
- **Lock contention** (findings.md, RTX 5090 D run):
  - `the views' lock`: 38.3 ms / 5 s (max 96 ms) in run A.
  - `the texture queue's lock`: 226.4 ms / 5 s (max 666 ms) in run B — 6–10x
    the views' lock; 34,000–78,591 lock takes in busy windows.
  - `due_and_census` holds the `Mutex` for 51–70 ms / 5 s scanning
    `BTreeMap<u32, Waiting>`.
- **No per-thread CPU workload visibility** beyond coarse frame-line numbers;
  per-thread CPU time is not reported.

## 4. GPU command submission and synchronization

- One D3D12 device + one direct queue (host.rs decision 0007). Optional copy
  queue (`relay_copying`) behind `OnceLock`.
- Submission: prepare lists, send, wait on fence, copy back (relay). Single
  queue, single fence.
- Retired objects: 16 shards of `VecDeque<(u64, Retired)>`, dropped when the
  submission finishes — frees descriptor-slot resources only after the wait.
- `Shadow` tracks GPU read-only / writable / written title memory by address,
  with per-page directory and a copy-on-card for shader-read pages.

### Weaknesses
- **Serialization**: "every submission is waited for, so CPU and GPU never
  overlap" — the GPU idles while the CPU prepares the next submission
  (findings.md: "the card idle behind us", ~8 ms/frame on RTX 5080).
- Single queue means compute, copy, and graphics compete for the same
  submission serialisation point; no queue-level prioritisation.
- Fence waited on the CPU thread before the next submission is built — a
  CPU stall, not GPU pipelining.
- No multi-frame-in-flight (no 2–3 frame pipeline); the CPU cannot get ahead
  of the GPU.

## 5. Memory allocation patterns (RAM)

- `mimalloc` global allocator; `Counting` diagnostics allocator only in
  diagnostics builds.
- `Shadow` arenas: 64 MiB arenas, up to 3 GiB of pages (`MOST = 3 << 14`
  pages), `ARENA = 64 << 20`.
- `memory.rs` fault pages: up to 1024 MiB default (`FAULT_MB`), `FAULTS_ALL =
  2048` pages once-only budget.
- Lists' allocators reported at 40–46 GB private (findings.md), windows 7 GB,
  uploads 4 GB.
- `Counting` allocator gated on `diagnostics` — release builds have no
  allocation-rate visibility.
- Unbounded `BTreeMap<u32, Waiting>` scanned linearly each frame.

### Weaknesses
- No explicit RAM budget; allocation grows with title behaviour ("Memory usage
  grows too aggressively during execution").
- `Counting` only available in diagnostics — cannot detect growth in release.
- File-backed CPU mirrors and host copies of textures/buffers duplicate data.
- `MOST` = 3 GiB of title-memory pages held unbounded by default.
- 40–46 GB private RAM on a 64 GB machine indicates the target (24 GB) would
  be exceeded; the README itself requires "32 GB of RAM or more", which the
  user's 24 GB machine does not meet.

## 6. VRAM allocation and residency

- `Host::video_memory` reads the adapter's budget (`IDXGIAdapter3`).
- Textures get a host copy; buffers a host copy when a draw reads them
  (`shadow`).
- `TextureQueue` manages texture residency with `due` frames; `census` scans
  all slots each frame.
- Frame generation holds back a fifth of the VRAM budget.
- `VICTORY_RT_FAULT_MB` bounds faulted pages (1 GiB default).
- `page_directory` maps title address → copy; shader reads a copy brought up
  to date over the bus every step.

### Weaknesses
- Textures duplicated: host copy + GPU resource + (for compute-written ones)
  read-back to title memory.
- No dynamic VRAM budget responsive to actual usage; budget held back is a
  static fraction.
- Texture cache eviction is frame-count based (`due`), not LRU/usage-based.
- No defragmentation or compaction of GPU allocations.
- Upload buffers not bounded; `VICTORY_ROOT_UAV_MB` only bounds the root path.

## 7. Texture management

- `TextureQueue` in `descriptor/host.rs` (`Entry` packed to 32 bytes).
- Host copies of textures; GPU resources; shadow copies for shader reads.
- Read-back for textures compute passes write and physics samples on CPU
  (`VICTORY_TEXTURE_BACK`).
- `TextureQueue::collect_due_and_census` scans entries; buckets by `due` frame.

### Weaknesses
- 400,000 slots looked at / 40,000 mirrored per frame, most empty.
- No streaming mip selection; full textures resident regardless of screen
  size/distance.
- Duplication across host mirror, GPU resource, and read-back copy.
- Census scan is O(slots) every frame with a mutex.

## 8. Shader handling

- `victory-shader`: GFX10 container → SSA → structure → resource tracking →
  DXIL emit, validated by `dxil.dll` optionally.
- Translated at pipeline creation; content-addressed (blake3) cache.
- `victory translate` / `victory warm` pre-fill cache.
- 25,760 shaders in cache; 225 do not translate (198 non-graphics/compute,
  22 wave64 without wave32 lowering, 5 descriptor-only data reads).
- Pipeline compilation: 4,010 used pipelines in 567 s (median 202 ms, p99
  10,764 ms, max 19,421 ms).

### Weaknesses
- Shader translation on the CPU at pipeline creation stalls the frame when a
  new shader appears ("1,100 pipelines in flight at the start, drained after
  3.5 min").
- No asynchronous shader compilation pipeline; compilation blocks submission.
- 22 wave64 programs have no wave32 lowering → dropped draws / black screen on
  NVIDIA (32-lane waves).
- No shader binary cache persistence across driver versions beyond content
  hash (driver changes invalidate).

## 9. Resource lifetime

- `RETIRED` shards (16) hold `Box<dyn Any>` / `ID3D12Resource` until the
  submission fence finishes.
- `Shadow` pages kept for the rest of the run once held ("shortcut: a page
  held for anything else is kept for the rest of the run").
- Packed structures gone when no header over `SWEEP` (128) frames.
- Descriptor slots freed only after submission completes.

### Weaknesses
- "A page held for anything else is kept for the rest of the run" — no release
  pressure; monotonic growth.
- No per-resource last-used timestamp for LRU eviction (only frame-count
  `due`).
- Retired objects accumulate across submissions until fence completion — with
  single-queue serialization this is bounded by one frame, but with any
  future overlap it could grow.

## 10. Caching mechanisms

- Content-addressed shader/pipeline cache (blake3) in `cache_dir`.
- `host-pipelines.bin` library (35.5 MB saved/loaded).
- `TextureQueue` residency cache (`due`-frame buckets).
- `BTreeMap<u32, Waiting>` for pending waits.
- `Counting` allocator (diagnostics only).

### Weaknesses
- Pipeline library hashed by running `victory.exe` path → every new worktree
  re-warms ~4,250 pipelines (~6.5 min) unless `VICTORY_WARM_SHARED=1`.
- No cache-size cap; `host-pipelines.bin` grows unbounded (17 KB → 35.5 MB).
- Shader cache has no eviction; old shaders never removed.
- `BTreeMap` scanned linearly for census — O(n) per frame.

## 11. Data duplication

- Texture: host mirror + GPU resource + shadow copy + read-back copy.
- Title memory: buffer copy + arena copy + page directory + card copy.
- Descriptor records: 40,000 mirrored/frame, mostly empty.
- Root views: 256 KiB from each root view outside buffers + 4 MiB per UAV +
  first page of every upload-named structure — overlapping reads.

### Weaknesses
- No copy-on-write or shared backing for identical resources.
- No deduplication of identical textures (by content hash).
- Upload memory duplicated between CPU staging and GPU upload heap.

## 12. Threading model

- Named `std::thread`s: `victory-relay`, `victory-window`, `victory-heap-sync`,
  `victory-pipelines-{i}`, `victory-list-{i}`.
- `Mutex`/`Condvar`/`mpsc`/`OnceLock`/atomics; poisoned mutexes recovered via
  `.unwrap_or_else(|e| e.into_inner())` (620 uses in victory-gpu).
- `xasync` console APIs implemented on threads (spawns a thread, completes
  `XOVERLAPPED`).
- `place_process` / `keep_off_the_frames_cores` pin to cores with larger LLC.

### Weaknesses
- Fixed thread counts, no dynamic scaling to core count (user has 6c/12t; code
  measured on 8c/16t, 16c/32t).
- No work-stealing thread pool; queues are per-thread with no back-pressure.
- `Mutex`-heavy (views lock, texture queue lock) — contention serialises
  recording threads.
- No CPU affinity control for the submission thread vs worker threads beyond
  coarse placement.

## 13. Bottlenecks (measured, from findings.md)

1. **Submission thread serialization** — prepare/send/wait/copy-back per
   submission; CPU and GPU never overlap (`VICTORY_LATE_WAIT=1` moves the wait
   but frame median stays put: "the buckets trade places").
2. **Texture queue lock** — 226 ms/5s wait; 34–78k lock takes/busy window.
3. **Views lock** — 38 ms/5s (run A), 18 ms (run B after split + FxHasher).
4. **Upload-memory fill waits** — 174 MiB heap view stalls shader-write
   comparisons; `VICTORY_GPU_RO_SKIP` clips read-only prefix → +16% FPS.
5. **Shader/pipeline compilation** — 1,100 in flight at start; 3.5 min to
   drain; first 3 minutes run at 1–4 fps.
6. **Memory compares moved to card** — 11→22 fps on the base.
7. **GPU idle behind CPU** — ~8 ms/frame on RT 5080; card waits for submitting
   thread.

## 14. Existing optimizations that are genuinely effective

| Optimization | Effect |
|--------------|--------|
| Memory compares on the card (`VICTORY_GPU_RO_SKIP`) | +16% FPS (DLSS perf), -74% card fills/frame |
| `VIEWS` split + `FxHasher` (64-bit) | -52% views-lock wait, -2.8 ms heaviest bucket |
| `Counting` allocator off in release (#548) + `VICTORY_CARD_AWAKE=0` | -4.8 ms/frame submitting thread (-10.1%) |
| Texture read-back (`VICTORY_TEXTURE_BACK`) | fixes boat/ocean physics sampling |
| `VICTORY_LATE_WAIT=1` | preparing 236→117 ms (but frame median unchanged) |
| Two frames in flight end-to-end design | the remaining lever for 15+ fps at Series X |
| BCPack/zlib-rs AVX2/SSE4.2 | fast texture decompression |

## 15. Components to redesign or eliminate

| Component | Problem | Action |
|-----------|---------|--------|
| Single `Host` struct | monolithic, serializes everything | Split into device, queue, submitter, presenter |
| Single queue + fence wait | CPU/GPU never overlap | Multi-frame-in-flight, separate copy/compute queues |
| `TextureQueue` mutex + `BTreeMap` census | 226 ms/5s lock wait | Lock-free dense array + O(1) due indexing |
| `mimalloc` + `Counting` (diagnostics only) | no release-build allocation visibility | Always-on allocation tracker + explicit RAM budget |
| Shader translation at pipeline creation | stalls frames | Async compilation pipeline + persistent cache |
| Texture host+GPU+shadow duplication | VRAM waste | Single residency with streaming + shared backing |
| "page held for rest of run" | monotonic RAM growth | LRU eviction + per-resource lifetime |
| Fixed thread counts | no scaling to 6c/12t | Work-stealing pool sized to cores |
| No VRAM budget responsiveness | static hold-back fraction | Dynamic budget + eviction on pressure |
| 482 env switches, no registry | scattered behaviour | Centralized typed config |

## 16. Known graphical defects and probable root causes

| Defect | Probable root cause |
|--------|---------------------|
| Draws skipped on NVIDIA | view heap capped below title request; descriptor pool exhausted |
| Menus/loading screens/subtitles black (Series S) | interface plane not laid over game |
| Moving faces | face network carried as integers |
| Intro video flicker | frames out of order |
| Black blobs on faces/air | bad shader number spread by blur/upscaler |
| White hazy rooms / rainbow glitter | ray tracing with structure builder off; wrong passes left in |
| Every ray missed | dispatch flag says counts are threads not groups |
| Dark water tiles | water light programs only correct on 32-lane cards |
| Blocky patches | indirect dispatches cut at 65,535 groups |
| Square holes/dashed shadow edges | quad neighbour reads; helper lanes excluded on NVIDIA |
| Cube reflections blurred/wrong materials | DXIL `Log` base-2; normalized buffer codes one step off |
| White-outs/black holes | thousands of draws dropped for missing RT structure |

## 17. Assessment vs. target hardware

| Item | User hardware | Original assumption | Gap |
|------|---------------|---------------------|-----|
| CPU | Ryzen 5 5600 (6c/12t) | measured on 8c/16t–16c/32t | thread counts oversubscribed for 6c |
| GPU | RTX 3060 Ti 8 GB | RTX 40/50, 12–32 GB | 8 GB VRAM is the hard constraint; frame gen needs room |
| RAM | 24 GB | 32–64 GB required | original needs 32+ GB; 24 GB will be exceeded |
| Target | 1280x720, 30 FPS | 2560x1440, DLSS Quality | resolution + upscaler must be downgraded |

Conclusion: the original architecture is **not salvageable by patching**. Its
serialization, unbounded memory, fixed threading, single-queue submission, and
32 GB RAM assumption conflict directly with the user's 6c/12t CPU, 8 GB VRAM,
and 24 GB RAM. A ground-up rebuild is justified.

## 18. Audit summary — what the rebuild must fix

1. Replace single-queue serialized submission with a multi-frame-in-flight
   pipeline (CPU gets ahead of GPU).
2. Replace unbounded allocation with explicit RAM + VRAM budgets, trackers,
   pools, and LRU eviction.
3. Replace fixed thread counts with a core-sized work-stealing pool.
4. Replace the contended `TextureQueue`+`BTreeMap` with lock-free dense
   structures and O(1) due indexing.
5. Move shader compilation off the critical path (async + persistent cache).
6. Eliminate texture/buffer duplication (shared backing, copy-on-write).
7. Add always-on diagnostics (FPS, frame time, CPU/GPU/RAM/VRAM, queues,
   cache, allocation rates).
8. Provide safe fallbacks for unimplemented graphics features instead of
   silent corruption.
9. Target 1280x720 / 30 FPS on Ryzen 5 5600 + RTX 3060 Ti 8 GB / 24 GB RAM.
