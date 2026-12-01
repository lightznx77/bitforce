# VIctory NVIDIA — Rebuild Architecture Design

## Design goals (target hardware)

| Hardware | Design implication |
|----------|-------------------|
| Ryzen 5 5600 (6c/12t) | 4–5 worker threads + 1 submission thread + 1 main thread; no oversubscription; work-stealing pool; main thread never blocked on GPU |
| RTX 3060 Ti (8 GB VRAM) | VRAM budget ≤ 6 GB for game resources; 2 GB reserved for OS/driver/framegen; no upfront bulk allocation; streaming residency |
| 24 GB RAM | RAM budget ≤ 16 GB for the port; headroom for Windows/drivers/browser; no paging |
| Target | 1280x720, stable 30 FPS; frame pacing via frame-time budget, not busy-wait |

## Guiding principles

1. **Correctness first**: never silently produce corrupted output; isolate
   unimplemented features behind a safe fallback; log what is disabled.
2. **Budgets, not limits**: every allocation goes through a tracked budget;
   exceeding it triggers eviction/back-pressure, not a crash.
3. **CPU gets ahead of GPU**: multi-frame-in-flight (2 frames) so the CPU
   prepares frame N+1 while the GPU executes frame N.
4. **No busy-waits, no unbounded queues**: every queue has a cap; full queues
   apply back-pressure to the producer.
5. **Measure everything**: always-on diagnostics report FPS, frame time,
   CPU/GPU/RAM/VRAM, queue depths, cache hit rates, allocation rates.

## New architecture

```
                         VICTORY REBUILD (new)
   game exe ─────► loader ─────► title (native x86-64)
                         │ imports/D3D12.X
                         ▼
                    hle ─────► host Windows DLLs
                         │ D3D12.X
                         ▼
                    gpu-core ─────► host D3D12 device/queues
                         │ command buffers
                         ▼
                    scheduler ─────► worker pool (4-5 threads)
                         │ command generation
                         ▼
                    submitter ─────► GPU (2 frames in flight)
                         │ fences, timeline semaphores
                         ▼
                    presenter ─────► swap chain / present
```

### Crates

| Crate | Responsibility |
|-------|----------------|
| `victory-core` | config (typed, central), logging, process-wide guards |
| `victory-mem` | RAM: budget, allocation tracker, reusable pools, bounded caches, LRU eviction, growth detection |
| `victory-vram` | VRAM: budget, residency, streaming, eviction, defrag, upload-buffer control |
| `victory-gpu` | host D3D12 device, command queues, resource objects, synchronization |
| `victory-render` | render pipeline: frame graph, command generation, submission, multi-frame-in-flight, workload distribution |
| `victory-shader` | shader handling: cache, async compilation, safe fallback for untranslatable shaders |
| `victory-diagnostics` | profiling: FPS, frame time, 1% lows, CPU/GPU/RAM/VRAM, queue depths, cache, allocation rates, bottleneck detection |
| `apps/victory` | CLI front end: run/play/config/benchmark |

### Threading model

- **Main thread** (1): title message pump, frame pacing, submits frame N to GPU, starts frame N+1 preparation. Never waits on GPU (uses timeline fence value, not CPU wait).
- **Submission thread** (1): owns the GPU direct queue; serializes command-buffer submission; signals timeline fences; never blocks the main thread.
- **Worker pool** (4 threads on 6c/12t): command-list generation, shader translation queuing, texture uploads, memory comparison. Work-stealing; bounded queues.
- **Copy thread** (1, optional): dedicated copy queue for uploads/read-backs, independent of graphics queue.

Total: ~6–7 threads, matching 6c/12t without oversubscription.

### Multi-frame-in-flight (MFF)

- Frame N: CPU records command buffer → submits → GPU executes.
- Frame N+1: CPU records while GPU executes N (overlap).
- Fence/timeline value per frame; CPU waits only on frame N-1's fence before reusing its command allocators (2-frame lag).
- If CPU gets too far ahead (>2 frames), back-pressure: main thread sleeps briefly.

### RAM management (`victory-mem`)

- **Explicit budget**: 16 GB default, configurable; split into sub-budgets (title memory, shader cache, uploads, diagnostics).
- **Allocation tracker**: every allocation recorded with size, tag, stack (optional), lifetime; reported to diagnostics.
- **Reusable pools**: fixed-size block pools for command buffers, descriptor records, steps; returned to pool, not freed.
- **Bounded caches**: shader cache, pipeline cache, texture cache — each with a max entry count + byte cap + LRU eviction.
- **Eviction policy**: LRU by last-use frame; when budget at 90%, evict coldest; at 100%, back-pressure (block producer until space freed).
- **Growth detection**: rolling window of allocation rate; if RAM grows >5% over 60 seconds with no free, log warning and trigger aggressive eviction.
- **Cleanup**: resources released on last reference; title-memory pages released after `SWEEP` frames of no ownership.

### VRAM management (`victory-vram`)

- **Budget**: 6 GB game-resource budget on 8 GB card (2 GB reserved). Read actual budget from `IDXGIAdapter3`; fall back to 6 GB conservative.
- **Residency**: textures/buffers tagged resident/evicted; only resident resources bound to command buffers.
- **Streaming**: mip-level streaming based on screen space; evict highest mips first under pressure.
- **Eviction**: LRU + size-aware (evict largest cold resource first); protected set for render targets bound this frame.
- **Upload buffers**: ring buffer of fixed size; double-buffered; discarded and reused each frame.
- **Defrag**: on budget pressure, coalesce free placement slots; no dynamic VRAM compaction (D3D12 doesn't support it) — instead reuse placement offsets.
- **Duplicate elimination**: content-addressed texture dedup (hash bytes → one GPU resource).
- **Dynamic response**: when VRAM >85% budget, reduce streaming mips, evict cold textures, skip non-visible uploads; when >95%, back-pressure.

### Render pipeline (`victory-render`)

- **Frame graph**: declarative render passes with declared inputs/outputs; the scheduler derives barriers and resource lifetimes automatically (no manual state tracking errors → fewer synchronization bugs).
- **Command generation**: workers build command lists in parallel into per-frame allocators; submission thread serializes them onto the GPU queue in dependency order.
- **Synchronization**: timeline semaphores (D3D12 fence values) per frame; GPU waits on previous frame's render-complete before reading shared resources; CPU waits only on reclaim fence (2 frames back).
- **Shader pipeline**: translation queued to worker pool; pipeline created async; if not ready, use a safe fallback pipeline (solid colour / depth-only) and log — never corrupted output.
- **Render states**: explicit state object per pass; validated before binding; unknown states → fallback, log warning.

### Shader handling (`victory-shader`)

- Content-addressed cache (blake3) on disk + memory LRU.
- Translation submitted to worker pool; non-blocking.
- Untranslatable shaders (wave64 without wave32 lowering, descriptor-only data) → safe fallback pipeline + log; title continues rendering (possibly degraded but not corrupted).
- Persistent cache keyed by shader content hash + driver version; driver change invalidates.

### Diagnostics (`victory-diagnostics`)

Always-on, low-overhead, sampled (not per-frame logging):
- FPS, frame time (avg, p1%, p99), frame-time consistency
- CPU utilization (total + per-thread)
- GPU utilization (via DXGI/query, not fake)
- RAM usage (peak/avg/allocation rate)
- VRAM usage (resident/evicted/budget %)
- Cache usage (shader, pipeline, texture — hit/miss, evictions)
- Queue sizes (submit, worker, upload)
- Upload activity (bytes/frame)
- GPU idle time / CPU wait time (from fence deltas)
- Bottleneck indicators (auto-detect: submission-bound vs GPU-bound vs memory-bound)

Output: structured log lines every 5 seconds + per-frame ring buffer (last 600 frames) queryable on demand. No unbounded log growth.

## Why this is better than the original

| Area | Original | Rebuild |
|------|----------|---------|
| Submission | serialized, CPU waits GPU | MFF, 2 frames in flight, overlap |
| Queues | unbounded, mutex-heavy | bounded, work-stealing, lock-free where hot |
| RAM | no budget, 32–64 GB assumed | 16 GB budget, tracker, pools, eviction |
| VRAM | static hold-back, duplicated | 6 GB dynamic budget, streaming, dedup |
| TextureQueue | mutex + BTreeMap census, 226 ms/5s | lock-free dense array, O(1) due |
| Threads | fixed counts, measured on 16c/32t | pool sized to 6c/12t, no oversubscription |
| Shaders | sync translation stalls frame | async worker pool + fallback pipeline |
| Diagnostics | build-flag gated, coarse | always-on, sampled, bottleneck detection |
| Correctness | silent corruption possible | fallback pipeline + log on unimplemented |

## Configuration (typed, central, replaces 482 env switches)

A single `victory.toml` + env override, parsed into typed structs:
- `[ram] budget_gb`, `[vram] budget_gb`, `[render] frames_in_flight`, `[threads] workers`, `[diagnostics] interval_s`.

Env `VICTORY_*` still read but mapped into the typed config at startup (one place).

## Fallback policy

| Feature | If unimplemented | Behaviour |
|---------|------------------|-----------|
| Ray tracing | BVH builder unavailable | Ambient light estimate (already in fork); log "ray tracing off" |
| Wave64 shaders | no wave32 lowering | Skip shader, draw with fallback pipeline; log |
| DLSS/FSR files missing | no SDK | Title's own upscaler; log "DLSS unavailable" |
| Shader translation failure | bad container | Solid-colour fallback; log shader hash |
| GPU out of memory | budget exceeded | Evict cold textures; reduce mips; back-pressure |
