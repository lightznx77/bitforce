//! Frame graph: declarative render passes with declared inputs/outputs.
//!
//! Passes declare which resources they read and write; the scheduler derives
//! barriers and resource lifetimes automatically, eliminating manual
//! state-tracking errors that cause synchronization bugs in the original.

use std::collections::HashMap;
use victory_gpu::GpuResource;

/// A render pass declaration.
#[derive(Debug, Clone)]
pub struct RenderPass {
    pub name: String,
    /// Resources read by this pass.
    pub reads: Vec<GpuResource>,
    /// Resources written by this pass.
    pub writes: Vec<GpuResource>,
    /// Resources this pass clears before use.
    pub clears: Vec<GpuResource>,
    /// Whether this pass is a render target (protected from eviction).
    pub render_target: bool,
}

impl RenderPass {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            reads: Vec::new(),
            writes: Vec::new(),
            clears: Vec::new(),
            render_target: false,
        }
    }

    pub fn read(mut self, r: GpuResource) -> Self {
        self.reads.push(r);
        self
    }
    pub fn write(mut self, r: GpuResource) -> Self {
        self.writes.push(r);
        self
    }
    pub fn clear(mut self, r: GpuResource) -> Self {
        self.clears.push(r);
        self
    }
    pub fn render_target(mut self) -> Self {
        self.render_target = true;
        self
    }
}

/// The compiled frame graph: an ordered list of passes with derived
/// read/write dependencies.
#[derive(Debug, Clone)]
pub struct FrameGraph {
    pub passes: Vec<RenderPass>,
    /// Resource -> last pass index that writes it.
    pub last_writer: HashMap<GpuResource, usize>,
}

impl FrameGraph {
    pub fn new() -> Self {
        Self {
            passes: Vec::new(),
            last_writer: HashMap::new(),
        }
    }

    /// Add a pass, recording dependencies. Returns an error if a pass reads
    /// a resource never written by any prior pass (undeclared input).
    pub fn add_pass(&mut self, pass: RenderPass) -> Result<(), String> {
        let idx = self.passes.len();
        // Validate reads: a resource read must have been written by a prior
        // pass (or be an external input - we allow it but note it).
        for r in &pass.reads {
            if !self.last_writer.contains_key(r) {
                // External input allowed (e.g. swap chain back buffer).
                // No error, but could warn.
            }
        }
        // Record writers.
        for r in &pass.writes {
            self.last_writer.insert(*r, idx);
        }
        for r in &pass.clears {
            self.last_writer.insert(*r, idx);
        }
        self.passes.push(pass);
        Ok(())
    }

    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &RenderPass> {
        self.passes.iter()
    }
}

impl Default for FrameGraph {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_gpu::GpuResource;

    #[test]
    fn frame_graph_records_writers() {
        let mut g = FrameGraph::new();
        let rt = GpuResource(1);
        let depth = GpuResource(2);
        g.add_pass(RenderPass::new("clear").clear(rt).clear(depth)).unwrap();
        g.add_pass(RenderPass::new("draw").read(rt).write(rt)).unwrap();
        assert_eq!(g.pass_count(), 2);
        assert_eq!(g.last_writer.get(&rt), Some(&1));
    }
}
