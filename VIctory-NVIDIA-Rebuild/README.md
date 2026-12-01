# VIctory NVIDIA Rebuild

A D3D12 compatibility layer rebuilt from the ground up for Xbox Series titles,
targeting Ryzen 5 5600 (6c/12t), RTX 3060 Ti 8 GB, 24 GB RAM, 1280x720 @ 30 FPS.

## Project Structure

```
crates/
  victory-core/      # Configuration, logging, process-wide guards
  victory-mem/       # RAM allocation, block pool, tracking
  victory-vram/      # VRAM budget, residency, streaming, eviction
  victory-gpu/       # D3D12 device, queues, fences, resources (d3d12 feature)
  victory-render/    # Frame graph, work-stealing pool, submission
  victory-shader/    # Shader hashing, classification, async compile
  victory-diagnostics/# Frame timing, P1 low, bottlenecks, snapshots
apps/
  victory/           # CLI front end (run, play, config, benchmark)
docs/
  ARCHITECTURE.md    # Design spec
  TECHNICAL_AUDIT.md # Original project audit
```

## Build System

Standard Rust Cargo workspace (edition 2024, resolver 3).

```bash
cargo build --release      # Release build (LTO enabled)
cargo test --release       # Run all tests
cargo clippy               # Lint
```

### Feature flags

- `victory-gpu/d3d12` — Enable real Direct3D 12 backend (Windows + GPU required).
  Disabled by default; the stub backend returns `GpuResult::Ok`.

## Target Hardware

| Component | Spec |
|-----------|------|
| CPU | Ryzen 5 5600 (6c/12t) |
| GPU | RTX 3060 Ti 8 GB |
| RAM | 24 GB |
| Display | 1280x720 @ 30 FPS |

### Budgets

- VRAM: 6 GiB of 8 GiB (eviction at 85%, back-pressure at 95%)
- RAM: 16 GB budget
- Frames in flight: 2
- Worker threads: 4 (work-stealing pool)

## CLI

```bash
cargo run --release -- run --exe <path> --console series-s
cargo run --release -- play
cargo run --release -- config
cargo run --release -- benchmark --frames 120
```

## License

GPL-3.0-or-later
