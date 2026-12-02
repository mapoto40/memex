//! A small force-directed layout for the graph view.
//!
//! Plain O(n²) repulsion: about half a million pair interactions per step
//! for 1,000 nodes, a couple of milliseconds in WebAssembly. The simulation
//! cools down and stops, so an idle graph costs nothing.

use std::collections::VecDeque;

#[derive(Debug, Clone, Default)]
pub struct Sim {
    pub x: Vec<f32>,
    pub y: Vec<f32>,
    vx: Vec<f32>,
    vy: Vec<f32>,
    pub edges: Vec<(usize, usize)>,
    degree: Vec<f32>,
    /// Remaining energy: 1.0 right after a change, 0 when settled.
    pub alpha: f32,
    /// Node held in place by the pointer.
    pub pinned: Option<usize>,
}

const REPULSION: f32 = 1100.0;
const SPRING: f32 = 0.045;
const REST: f32 = 46.0;
const GRAVITY: f32 = 0.055;
const DAMPING: f32 = 0.82;
const MAX_SPEED: f32 = 40.0;

impl Sim {
    /// Nodes start on a sunflower spiral: deterministic and already spread out.
    pub fn new(nodes: usize, edges: Vec<(usize, usize)>) -> Sim {
        let edges: Vec<(usize, usize)> =
            edges.into_iter().filter(|(a, b)| a != b && *a < nodes && *b < nodes).collect();
        let mut degree = vec![0.0f32; nodes];
        for (a, b) in &edges {
            degree[*a] += 1.0;
            degree[*b] += 1.0;
        }
        let (mut x, mut y) = (Vec::with_capacity(nodes), Vec::with_capacity(nodes));
        for i in 0..nodes {
            let r = 14.0 * (i as f32 + 0.5).sqrt();
            let a = i as f32 * 2.399_963_1;
            x.push(r * a.cos());
            y.push(r * a.sin());
        }
        Sim { x, y, vx: vec![0.0; nodes], vy: vec![0.0; nodes], edges, degree, alpha: 1.0, pinned: None }
    }

    pub fn len(&self) -> usize {
        self.x.len()
    }

    pub fn is_empty(&self) -> bool {
        self.x.is_empty()
    }

    pub fn settled(&self) -> bool {
        self.alpha < 0.005
    }

    /// Gives the layout some energy again (after dragging a node).
    pub fn reheat(&mut self, alpha: f32) {
        self.alpha = self.alpha.max(alpha);
    }

    pub fn move_node(&mut self, i: usize, x: f32, y: f32) {
        if i < self.len() {
            self.x[i] = x;
            self.y[i] = y;
            self.vx[i] = 0.0;
            self.vy[i] = 0.0;
        }
    }

    /// Advances the simulation by one step. Returns false once settled.
    pub fn step(&mut self) -> bool {
        if self.settled() {
            return false;
        }
        let n = self.len();
        let alpha = self.alpha;
        for i in 0..n {
            let (xi, yi) = (self.x[i], self.y[i]);
            let (mut fx, mut fy) = (0.0f32, 0.0f32);
            for j in (i + 1)..n {
                let mut dx = xi - self.x[j];
                let mut dy = yi - self.y[j];
                let mut d2 = dx * dx + dy * dy;
                if d2 < 0.01 {
                    // Coincident nodes: push them apart in a stable direction.
                    dx = 0.1 + (i % 7) as f32 * 0.01;
                    dy = 0.1 + (j % 5) as f32 * 0.01;
                    d2 = dx * dx + dy * dy;
                }
                if d2 > 250_000.0 {
                    continue;
                }
                let f = REPULSION / d2;
                let (px, py) = (dx * f, dy * f);
                fx += px;
                fy += py;
                self.vx[j] -= px * alpha;
                self.vy[j] -= py * alpha;
            }
            self.vx[i] += fx * alpha;
            self.vy[i] += fy * alpha;
        }
        for &(a, b) in &self.edges {
            let dx = self.x[b] - self.x[a];
            let dy = self.y[b] - self.y[a];
            let d = (dx * dx + dy * dy).sqrt().max(0.01);
            let f = SPRING * (d - REST) / d * alpha;
            // Hubs move less than leaves.
            let (wa, wb) = (1.0 / (1.0 + self.degree[a] * 0.15), 1.0 / (1.0 + self.degree[b] * 0.15));
            self.vx[a] += dx * f * wa;
            self.vy[a] += dy * f * wa;
            self.vx[b] -= dx * f * wb;
            self.vy[b] -= dy * f * wb;
        }
        for i in 0..n {
            self.vx[i] -= self.x[i] * GRAVITY * alpha;
            self.vy[i] -= self.y[i] * GRAVITY * alpha;
            self.vx[i] *= DAMPING;
            self.vy[i] *= DAMPING;
            let speed = (self.vx[i] * self.vx[i] + self.vy[i] * self.vy[i]).sqrt();
            if speed > MAX_SPEED {
                self.vx[i] *= MAX_SPEED / speed;
                self.vy[i] *= MAX_SPEED / speed;
            }
            if self.pinned == Some(i) {
                self.vx[i] = 0.0;
                self.vy[i] = 0.0;
                continue;
            }
            self.x[i] += self.vx[i];
            self.y[i] += self.vy[i];
        }
        self.alpha *= 0.985;
        true
    }

    /// Bounding box `(min_x, min_y, max_x, max_y)`.
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        if self.is_empty() {
            return (-1.0, -1.0, 1.0, 1.0);
        }
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for i in 0..self.len() {
            b.0 = b.0.min(self.x[i]);
            b.1 = b.1.min(self.y[i]);
            b.2 = b.2.max(self.x[i]);
            b.3 = b.3.max(self.y[i]);
        }
        b
    }

    /// Index of the node under the point, if any (`radius(i)` in graph units).
    pub fn hit(&self, x: f32, y: f32, radius: impl Fn(usize) -> f32) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for i in 0..self.len() {
            let (dx, dy) = (self.x[i] - x, self.y[i] - y);
            let d2 = dx * dx + dy * dy;
            let r = radius(i);
            if d2 <= r * r && best.is_none_or(|(_, b)| d2 < b) {
                best = Some((i, d2));
            }
        }
        best.map(|(i, _)| i)
    }
}

/// Adjacency lists of an undirected graph.
pub fn adjacency(nodes: usize, edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut adj = vec![Vec::new(); nodes];
    for &(a, b) in edges {
        if a < nodes && b < nodes && a != b {
            adj[a].push(b);
            adj[b].push(a);
        }
    }
    adj
}

/// Nodes within `depth` links of `start` (the local graph).
pub fn neighbourhood(adj: &[Vec<usize>], start: usize, depth: usize) -> Vec<bool> {
    let mut seen = vec![false; adj.len()];
    if start >= adj.len() {
        return seen;
    }
    let mut queue = VecDeque::from([(start, 0usize)]);
    seen[start] = true;
    while let Some((node, d)) = queue.pop_front() {
        if d == depth {
            continue;
        }
        for &next in &adj[node] {
            if !seen[next] {
                seen[next] = true;
                queue.push_back((next, d + 1));
            }
        }
    }
    seen
}

/// Radius of a node, by degree.
pub fn node_radius(degree: usize) -> f32 {
    3.0 + (degree as f32).sqrt() * 1.6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_and_stays_finite() {
        let n = 200;
        let edges: Vec<(usize, usize)> = (1..n).map(|i| (i, i / 3)).collect();
        let mut sim = Sim::new(n, edges);
        let mut steps = 0;
        while sim.step() {
            steps += 1;
            assert!(steps < 2000, "never settles");
        }
        assert!(sim.settled());
        assert!(sim.x.iter().chain(sim.y.iter()).all(|v| v.is_finite()));
        let (x0, y0, x1, y1) = sim.bounds();
        assert!(x1 - x0 > 50.0 && y1 - y0 > 50.0);
        assert!(x1 - x0 < 20_000.0);
    }

    #[test]
    fn linked_nodes_end_up_closer_than_unlinked_ones() {
        let mut sim = Sim::new(4, vec![(0, 1)]);
        while sim.step() {}
        let d = |a: usize, b: usize| ((sim.x[a] - sim.x[b]).powi(2) + (sim.y[a] - sim.y[b]).powi(2)).sqrt();
        assert!(d(0, 1) < d(0, 2) || d(0, 1) < d(0, 3));
        assert!(d(0, 1) > 5.0);
    }

    #[test]
    fn bad_edges_are_dropped_and_pins_hold() {
        let mut sim = Sim::new(3, vec![(0, 7), (1, 1), (0, 2)]);
        assert_eq!(sim.edges, vec![(0, 2)]);
        sim.pinned = Some(0);
        sim.move_node(0, 500.0, 500.0);
        for _ in 0..50 {
            sim.step();
        }
        assert_eq!((sim.x[0], sim.y[0]), (500.0, 500.0));
        assert!(Sim::new(0, vec![]).is_empty());
    }

    #[test]
    fn local_graph() {
        // 0 - 1 - 2 - 3, and 4 alone.
        let adj = adjacency(5, &[(0, 1), (1, 2), (2, 3)]);
        assert_eq!(neighbourhood(&adj, 0, 1), [true, true, false, false, false]);
        assert_eq!(neighbourhood(&adj, 0, 2), [true, true, true, false, false]);
        assert_eq!(neighbourhood(&adj, 4, 2), [false, false, false, false, true]);
        assert_eq!(neighbourhood(&adj, 9, 2), [false; 5]);
    }

    #[test]
    fn hit_testing() {
        let mut sim = Sim::new(2, vec![]);
        sim.move_node(0, 0.0, 0.0);
        sim.move_node(1, 100.0, 0.0);
        assert_eq!(sim.hit(1.0, 1.0, |_| 5.0), Some(0));
        assert_eq!(sim.hit(98.0, 0.0, |_| 5.0), Some(1));
        assert_eq!(sim.hit(50.0, 0.0, |_| 5.0), None);
        assert!(node_radius(9) > node_radius(0));
    }
}
