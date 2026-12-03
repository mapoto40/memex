//! Graph view, pure parts: a force-directed layout (Barnes–Hut repulsion,
//! degree-aware links, weak centering), folder colors, label placement
//! without overlaps, and fitting the view.
//!
//! The layout follows the usual velocity-Verlet scheme of force simulations:
//! every step applies link, charge and centering forces to the velocities,
//! damps them, moves the nodes, and cools down. Once cool it stops, so an
//! idle graph costs nothing.

use std::collections::VecDeque;

// ----- simulation ---------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Sim {
    pub x: Vec<f32>,
    pub y: Vec<f32>,
    vx: Vec<f32>,
    vy: Vec<f32>,
    pub edges: Vec<(usize, usize)>,
    degree: Vec<f32>,
    /// Repulsive charge of each node (hubs push harder, so groups get room).
    charge: Vec<f32>,
    /// Per edge: (strength, rest length, share of the move taken by the target).
    links: Vec<(f32, f32, f32)>,
    /// Remaining energy: 1.0 right after a change, below `ALPHA_MIN` when settled.
    pub alpha: f32,
    /// Node held in place by the pointer.
    pub pinned: Option<usize>,
    tree: QuadTree,
}

const ALPHA_MIN: f32 = 0.002;
const ALPHA_DECAY: f32 = 0.022;
const VELOCITY_KEEP: f32 = 0.6;
const CENTERING: f32 = 0.03;
/// Strength of a link across folders, before the degrees are taken into account.
const CROSS_LINK: f32 = 0.3;
const THETA2: f32 = 0.81;
const DISTANCE_MAX2: f32 = 900.0 * 900.0;
const DISTANCE_MIN2: f32 = 16.0;

impl Sim {
    /// A layout without groups: every link is an ordinary tie.
    pub fn new(nodes: usize, edges: Vec<(usize, usize)>) -> Sim {
        Sim::with_groups(nodes, edges, &[])
    }

    /// `groups[i]` identifies the folder of node `i`. A link inside a folder
    /// (a client and its notes) is a strong, short tie; a link across folders
    /// (to a person, an index, a process) is weak and long, or the hubs that
    /// everything points to would glue all the groups into one ball.
    ///
    /// Nodes start on a sunflower spiral: deterministic and already spread out.
    pub fn with_groups(nodes: usize, edges: Vec<(usize, usize)>, groups: &[u32]) -> Sim {
        let edges: Vec<(usize, usize)> =
            edges.into_iter().filter(|(a, b)| a != b && *a < nodes && *b < nodes).collect();
        let mut degree = vec![0.0f32; nodes];
        for (a, b) in &edges {
            degree[*a] += 1.0;
            degree[*b] += 1.0;
        }
        let (mut x, mut y) = (Vec::with_capacity(nodes), Vec::with_capacity(nodes));
        for i in 0..nodes {
            let r = 12.0 * (i as f32 + 0.5).sqrt();
            let a = i as f32 * 2.399_963_1;
            x.push(r * a.cos());
            y.push(r * a.sin());
        }
        let charge = degree.iter().map(|d| 30.0 + 9.0 * d.sqrt()).collect();
        let grouped = groups.len() == nodes;
        let links = edges
            .iter()
            .map(|&(a, b)| {
                let (da, db) = (degree[a].max(1.0), degree[b].max(1.0));
                let (low, high) = (da.min(db), da.max(db));
                let (strength, rest) = if !grouped || groups[a] == groups[b] {
                    ((1.0 / low).min(0.8), 20.0 + 2.2 * high.sqrt())
                } else {
                    ((CROSS_LINK / (da * db).sqrt()).min(0.1), 70.0 + 3.0 * high.sqrt())
                };
                (strength, rest, da / (da + db))
            })
            .collect();
        Sim {
            x,
            y,
            vx: vec![0.0; nodes],
            vy: vec![0.0; nodes],
            edges,
            degree,
            charge,
            links,
            alpha: 1.0,
            pinned: None,
            tree: QuadTree::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.x.len()
    }

    pub fn is_empty(&self) -> bool {
        self.x.is_empty()
    }

    pub fn settled(&self) -> bool {
        self.alpha < ALPHA_MIN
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

    /// Starts from known positions (a filter changed: keep what was laid out).
    pub fn seed(&mut self, i: usize, x: f32, y: f32) {
        if i < self.len() && x.is_finite() && y.is_finite() {
            self.x[i] = x;
            self.y[i] = y;
        }
    }

    /// Advances the simulation by one step. Returns false once settled.
    pub fn step(&mut self) -> bool {
        if self.settled() {
            return false;
        }
        let n = self.len();
        let alpha = self.alpha;

        // Links: springs towards their rest length.
        for (e, &(a, b)) in self.edges.iter().enumerate() {
            let (strength, rest, bias) = self.links[e];
            let mut dx = self.x[b] + self.vx[b] - self.x[a] - self.vx[a];
            let mut dy = self.y[b] + self.vy[b] - self.y[a] - self.vy[a];
            if dx == 0.0 && dy == 0.0 {
                dx = 0.01 * (1.0 + (a % 7) as f32);
                dy = 0.01 * (1.0 + (b % 5) as f32);
            }
            let l = (dx * dx + dy * dy).sqrt();
            let f = (l - rest) / l * alpha * strength;
            self.vx[b] -= dx * f * bias;
            self.vy[b] -= dy * f * bias;
            self.vx[a] += dx * f * (1.0 - bias);
            self.vy[a] += dy * f * (1.0 - bias);
        }

        // Charge: every node repels every other one (Barnes–Hut approximation).
        self.tree.build(&self.x, &self.y, &self.charge);
        for i in 0..n {
            let (fx, fy) = self.tree.repulsion(i, self.x[i], self.y[i]);
            self.vx[i] += fx * alpha;
            self.vy[i] += fy * alpha;
        }

        for i in 0..n {
            // Weak centering keeps separate groups on screen; notes without
            // any link would otherwise drift far away from everything.
            let pull = if self.degree[i] == 0.0 { CENTERING * 5.0 } else { CENTERING };
            self.vx[i] -= self.x[i] * pull * alpha;
            self.vy[i] -= self.y[i] * pull * alpha;
            self.vx[i] *= VELOCITY_KEEP;
            self.vy[i] *= VELOCITY_KEEP;
            if self.pinned == Some(i) {
                self.vx[i] = 0.0;
                self.vy[i] = 0.0;
                continue;
            }
            self.x[i] += self.vx[i];
            self.y[i] += self.vy[i];
        }
        self.alpha += (0.0 - self.alpha) * ALPHA_DECAY;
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

    pub fn degree(&self, i: usize) -> usize {
        self.degree.get(i).copied().unwrap_or(0.0) as usize
    }
}

// ----- Barnes–Hut quadtree --------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
struct Cell {
    /// Center of charge and total charge of everything inside.
    cx: f32,
    cy: f32,
    charge: f32,
    /// Square covered by the cell.
    x0: f32,
    y0: f32,
    size: f32,
    /// Index of the first child (four consecutive cells), 0 for a leaf.
    children: u32,
    /// For a leaf: the point it holds (or the first of several coincident ones), -1 when empty.
    point: i32,
}

/// A quadtree over the nodes, rebuilt at every step (the buffer is reused).
#[derive(Debug, Clone, Default)]
pub struct QuadTree {
    cells: Vec<Cell>,
    stack: Vec<u32>,
}

const MAX_DEPTH: u32 = 24;

impl QuadTree {
    pub fn build(&mut self, x: &[f32], y: &[f32], charge: &[f32]) {
        self.cells.clear();
        if x.is_empty() {
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for i in 0..x.len() {
            x0 = x0.min(x[i]);
            y0 = y0.min(y[i]);
            x1 = x1.max(x[i]);
            y1 = y1.max(y[i]);
        }
        let size = (x1 - x0).max(y1 - y0).max(1.0) * 1.001;
        self.cells.push(Cell { x0, y0, size, point: -1, ..Default::default() });
        for i in 0..x.len() {
            self.insert(i, x[i], y[i], charge[i]);
        }
        // Children are always created after their parent: one backward pass
        // gives every cell its total charge and center of charge.
        for c in (0..self.cells.len()).rev() {
            let first = self.cells[c].children as usize;
            if first == 0 {
                continue;
            }
            let (mut q, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32);
            for child in &self.cells[first..first + 4] {
                q += child.charge;
                sx += child.cx * child.charge;
                sy += child.cy * child.charge;
            }
            let cell = &mut self.cells[c];
            cell.charge = q;
            if q > 0.0 {
                cell.cx = sx / q;
                cell.cy = sy / q;
            }
        }
    }

    fn insert(&mut self, i: usize, px: f32, py: f32, q: f32) {
        let mut c = 0usize;
        let mut depth = 0;
        loop {
            let cell = self.cells[c];
            if cell.children != 0 {
                c = self.child_for(c, px, py);
                depth += 1;
                continue;
            }
            if cell.point < 0 {
                let cell = &mut self.cells[c];
                cell.point = i as i32;
                cell.cx = px;
                cell.cy = py;
                cell.charge = q;
                return;
            }
            if depth >= MAX_DEPTH || (cell.cx == px && cell.cy == py) {
                // Coincident points share a leaf: their charges add up.
                let cell = &mut self.cells[c];
                let total = cell.charge + q;
                cell.cx = (cell.cx * cell.charge + px * q) / total;
                cell.cy = (cell.cy * cell.charge + py * q) / total;
                cell.charge = total;
                return;
            }
            // Split the leaf and push its point one level down.
            let first = self.cells.len() as u32;
            let half = cell.size / 2.0;
            for k in 0..4 {
                self.cells.push(Cell {
                    x0: cell.x0 + if k % 2 == 1 { half } else { 0.0 },
                    y0: cell.y0 + if k >= 2 { half } else { 0.0 },
                    size: half,
                    point: -1,
                    ..Default::default()
                });
            }
            let moved = self.child_for_first(first as usize, cell.x0, cell.y0, half, cell.cx, cell.cy);
            let target = &mut self.cells[moved];
            target.point = cell.point;
            target.cx = cell.cx;
            target.cy = cell.cy;
            target.charge = cell.charge;
            let parent = &mut self.cells[c];
            parent.children = first;
            parent.point = -1;
        }
    }

    fn child_for(&self, c: usize, px: f32, py: f32) -> usize {
        let cell = &self.cells[c];
        self.child_for_first(cell.children as usize, cell.x0, cell.y0, cell.size / 2.0, px, py)
    }

    fn child_for_first(&self, first: usize, x0: f32, y0: f32, half: f32, px: f32, py: f32) -> usize {
        first + usize::from(px >= x0 + half) + 2 * usize::from(py >= y0 + half)
    }

    /// Repulsive force on point `i` at `(px, py)` from all the others.
    pub fn repulsion(&mut self, i: usize, px: f32, py: f32) -> (f32, f32) {
        let (mut fx, mut fy) = (0.0f32, 0.0f32);
        if self.cells.is_empty() {
            return (fx, fy);
        }
        self.stack.clear();
        self.stack.push(0);
        while let Some(c) = self.stack.pop() {
            let cell = self.cells[c as usize];
            if cell.charge <= 0.0 {
                continue;
            }
            let dx = px - cell.cx;
            let dy = py - cell.cy;
            let mut d2 = dx * dx + dy * dy;
            let leaf = cell.children == 0;
            if leaf || cell.size * cell.size < THETA2 * d2 {
                if leaf && cell.point == i as i32 && d2 < 1e-9 {
                    continue; // itself
                }
                if d2 > DISTANCE_MAX2 {
                    continue;
                }
                let (mut ux, mut uy) = (dx, dy);
                if d2 < 1e-6 {
                    // Coincident with something else: push in a stable direction.
                    ux = 0.5 + (i % 7) as f32 * 0.1;
                    uy = 0.5 - (i % 5) as f32 * 0.1;
                    d2 = ux * ux + uy * uy;
                }
                if d2 < DISTANCE_MIN2 {
                    d2 = (DISTANCE_MIN2 * d2).sqrt();
                }
                let f = cell.charge / d2;
                fx += ux * f;
                fy += uy * f;
            } else {
                let first = cell.children;
                self.stack.extend_from_slice(&[first, first + 1, first + 2, first + 3]);
            }
        }
        (fx, fy)
    }
}

// ----- neighborhoods ---------------------------------------------------------------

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
pub fn neighborhood(adj: &[Vec<usize>], start: usize, depth: usize) -> Vec<bool> {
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
    2.6 + (degree as f32).sqrt() * 1.15
}

// ----- folder colors -------------------------------------------------------------

/// Hues of the folder palette, most distinct first: with a handful of
/// folders only the first ones are in use. Blue (the accent, reserved for
/// the current note) is left out.
const HUES: [u16; 16] = [30, 160, 268, 338, 52, 96, 305, 8, 182, 240, 76, 286, 130, 354, 18, 322];
/// Beyond one color per hue, the hues are reused at other lightness levels.
const TIERS: usize = 3;

/// Top-level folder of a note path (`""` for notes at the root).
pub fn top_folder(path: &str) -> &str {
    match path.split_once('/') {
        Some((first, _)) => first,
        None => "",
    }
}

fn name_hash(name: &str) -> u32 {
    // FNV-1a: stable across builds and platforms.
    let mut h: u32 = 0x811c_9dc5;
    for b in name.to_lowercase().bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Assigns a palette slot to every folder: derived from the folder name, so
/// a folder keeps its color from one visit to the next; two folders that
/// hash to the same hue are separated (in alphabetical order) while free
/// hues remain, then the hues are reused at another lightness.
pub fn folder_slots(folders: &[&str]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..folders.len()).collect();
    order.sort_by_key(|&i| folders[i].to_lowercase());
    let n = HUES.len();
    let mut taken = [false; HUES.len() * TIERS];
    let mut slots = vec![0; folders.len()];
    for i in order {
        let start = name_hash(folders[i]) as usize % n;
        let free = (0..TIERS)
            .flat_map(|tier| (0..n).map(move |k| tier * n + (start + k) % n))
            .find(|slot| !taken[*slot]);
        // More folders than colors: share the color the name asks for.
        let slot = free.unwrap_or(start);
        taken[slot] = true;
        slots[i] = slot;
    }
    slots
}

/// CSS color of a palette slot, readable on the dark or the light theme.
pub fn slot_color(slot: usize, dark: bool) -> String {
    let index = slot % HUES.len();
    let tier = (slot / HUES.len()) % TIERS;
    let hue = HUES[index];
    // Yellows and greens look brighter than violets at equal lightness.
    let bright = (40..=190).contains(&hue);
    let (s, l) = match (dark, bright) {
        (true, true) => (58, 60),
        (true, false) => (72, 72),
        (false, true) => (62, 34),
        (false, false) => (58, 46),
    };
    // The second half of the hues sits between the first ones: a lighter,
    // softer shade keeps neighbors apart. Reused hues change shade again.
    let (s, l): (i32, i32) = match (tier, index >= HUES.len() / 2) {
        (0, false) => (s, l),
        (0, true) => (s - 14, l + if dark { 10 } else { 12 }),
        (1, _) => (s - 28, l + if dark { -14 } else { 20 }),
        _ => (s + 14, l + if dark { -24 } else { -12 }),
    };
    format!("hsl({hue} {}% {}%)", s.clamp(20, 95), l.clamp(22, 86))
}

// ----- labels ---------------------------------------------------------------------

/// A label that wants to be drawn: its box on screen and how much it matters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelBox {
    pub node: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Higher is drawn first.
    pub priority: f32,
}

/// Chooses the labels to draw: in priority order, skipping any label whose
/// box overlaps one that is already placed, or an `obstacle` (the box of
/// another node; a label never collides with its own node, `obstacle.node`).
/// Returns the kept boxes, most important first. A coarse grid keeps this
/// linear in practice.
pub fn place_labels(mut candidates: Vec<LabelBox>, obstacles: &[LabelBox], max: usize) -> Vec<LabelBox> {
    candidates.sort_by(|a, b| {
        b.priority.partial_cmp(&a.priority).unwrap_or(std::cmp::Ordering::Equal).then(a.node.cmp(&b.node))
    });
    const CELL: f32 = 64.0;
    type Grid = std::collections::HashMap<(i32, i32), Vec<usize>>;
    let cells = |b: &LabelBox| {
        let (c0, c1) = ((b.x / CELL).floor() as i32, ((b.x + b.w) / CELL).floor() as i32);
        let (r0, r1) = ((b.y / CELL).floor() as i32, ((b.y + b.h) / CELL).floor() as i32);
        (c0..=c1).flat_map(move |c| (r0..=r1).map(move |r| (c, r)))
    };
    let hits =
        |a: &LabelBox, b: &LabelBox| a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
    let mut blocked: Grid = Grid::new();
    for (k, o) in obstacles.iter().enumerate() {
        if o.x.is_finite() && o.y.is_finite() && o.w.is_finite() && o.h.is_finite() {
            for cell in cells(o) {
                blocked.entry(cell).or_default().push(k);
            }
        }
    }
    let mut grid: Grid = Grid::new();
    let mut placed: Vec<LabelBox> = Vec::new();
    for b in candidates {
        if placed.len() >= max {
            break;
        }
        if !(b.w.is_finite() && b.x.is_finite() && b.y.is_finite()) || b.w <= 0.0 {
            continue;
        }
        let overlaps = cells(&b).any(|cell| {
            grid.get(&cell).is_some_and(|list| list.iter().any(|&k| hits(&b, &placed[k])))
                || blocked.get(&cell).is_some_and(|list| {
                    list.iter().any(|&k| obstacles[k].node != b.node && hits(&b, &obstacles[k]))
                })
        });
        if overlaps {
            continue;
        }
        for cell in cells(&b) {
            grid.entry(cell).or_default().push(placed.len());
        }
        placed.push(b);
    }
    placed
}

/// Whether a node of this degree gets a label at this zoom level when
/// nothing is hovered: hubs first, everything once zoomed in.
pub fn label_visible(degree: usize, scale: f32, nodes: usize) -> bool {
    nodes <= 40 || scale * (5.0 + (degree as f32).sqrt() * 3.2) >= 9.5
}

// ----- fitting --------------------------------------------------------------------

/// Padding of the viewport, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Padding {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// The canvas a graph is fitted into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub pad: Padding,
    /// Room kept under the lowest node for its label, in pixels.
    pub label_below: f32,
    pub max_scale: f32,
}

/// Scale and translation that show every point — and its label, `half_label[i]`
/// pixels wide on each side — inside the padded viewport.
/// Returns `(scale, tx, ty)` with `screen = graph * scale + t`.
pub fn fit_view(x: &[f32], y: &[f32], half_label: &[f32], view: Viewport) -> (f32, f32, f32) {
    let Viewport { width, height, pad, label_below, max_scale } = view;
    if x.is_empty() {
        return (1.0, width / 2.0, height / 2.0);
    }
    let avail_w = (width - pad.left - pad.right).max(40.0);
    let avail_h = (height - pad.top - pad.bottom - label_below).max(40.0);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (px, py) in x.iter().zip(y) {
        x0 = x0.min(*px);
        x1 = x1.max(*px);
        y0 = y0.min(*py);
        y1 = y1.max(*py);
    }
    let mut scale = (avail_w / (x1 - x0).max(1.0)).min(avail_h / (y1 - y0).max(1.0)).clamp(0.02, max_scale);
    // Labels have a fixed size on screen: shrink until the widest ones fit too.
    let extent = |scale: f32| {
        let (mut l, mut r) = (f32::MAX, f32::MIN);
        for (i, px) in x.iter().enumerate() {
            let hw = half_label.get(i).copied().unwrap_or(0.0);
            l = l.min(px * scale - hw);
            r = r.max(px * scale + hw);
        }
        (l, r)
    };
    for _ in 0..6 {
        let (l, r) = extent(scale);
        if r - l <= avail_w + 0.5 {
            break;
        }
        scale = (scale * avail_w / (r - l)).max(0.02);
    }
    let (l, r) = extent(scale);
    let tx = pad.left + (avail_w - (r - l)) / 2.0 - l;
    let ty = pad.top + (avail_h - (y1 - y0) * scale) / 2.0 - y0 * scale;
    (scale, tx, ty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(sim: &mut Sim) -> usize {
        let mut steps = 0;
        while sim.step() {
            steps += 1;
            assert!(steps < 2000, "never settles");
        }
        steps
    }

    fn dist(sim: &Sim, a: usize, b: usize) -> f32 {
        ((sim.x[a] - sim.x[b]).powi(2) + (sim.y[a] - sim.y[b]).powi(2)).sqrt()
    }

    #[test]
    fn settles_and_stays_finite() {
        let n = 200;
        let edges: Vec<(usize, usize)> = (1..n).map(|i| (i, i / 3)).collect();
        let mut sim = Sim::new(n, edges);
        let steps = run(&mut sim);
        assert!(steps > 50 && steps < 400, "{steps}");
        assert!(sim.settled());
        assert!(sim.x.iter().chain(sim.y.iter()).all(|v| v.is_finite()));
        let (x0, y0, x1, y1) = sim.bounds();
        assert!(x1 - x0 > 50.0 && y1 - y0 > 50.0);
        assert!(x1 - x0 < 20_000.0);
    }

    #[test]
    fn linked_nodes_end_up_closer_than_unlinked_ones() {
        let mut sim = Sim::new(4, vec![(0, 1)]);
        run(&mut sim);
        assert!(dist(&sim, 0, 1) < dist(&sim, 0, 2) || dist(&sim, 0, 1) < dist(&sim, 0, 3));
        assert!(dist(&sim, 0, 1) > 5.0);
    }

    #[test]
    fn groups_separate_even_when_they_share_a_hub() {
        // Two cliques of 8 notes; every note also links to one hub (an index).
        let mut edges = Vec::new();
        for g in 0..2 {
            for a in 0..8 {
                for b in (a + 1)..8 {
                    edges.push((g * 8 + a, g * 8 + b));
                }
                edges.push((g * 8 + a, 16));
            }
        }
        let mut sim = Sim::new(17, edges);
        run(&mut sim);
        let center = |g: usize| {
            let (mut cx, mut cy) = (0.0, 0.0);
            for i in 0..8 {
                cx += sim.x[g * 8 + i] / 8.0;
                cy += sim.y[g * 8 + i] / 8.0;
            }
            (cx, cy)
        };
        let (a, b) = (center(0), center(1));
        let between = ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
        let mut within = 0.0f32;
        for i in 0..8 {
            within = within.max(((sim.x[i] - a.0).powi(2) + (sim.y[i] - a.1).powi(2)).sqrt());
        }
        assert!(between > 1.6 * within, "groups overlap: between {between}, radius {within}");
    }

    #[test]
    fn folders_form_separate_groups_despite_global_hubs() {
        // Three "clients": a brief (local hub) with 12 notes each. Every note
        // also links to one of two people who are linked to everything.
        let mut edges = Vec::new();
        let mut groups = Vec::new();
        for g in 0..3usize {
            let brief = g * 13;
            groups.push(g as u32);
            for k in 1..13 {
                groups.push(g as u32);
                edges.push((brief + k, brief));
                edges.push((brief + k, 39 + k % 2));
            }
        }
        groups.extend([9, 9]);
        let measure = |sim: &Sim| {
            let center = |g: usize| {
                let (mut cx, mut cy) = (0.0, 0.0);
                for i in 0..13 {
                    cx += sim.x[g * 13 + i] / 13.0;
                    cy += sim.y[g * 13 + i] / 13.0;
                }
                (cx, cy)
            };
            let mut radius = 0.0f32;
            let mut gap = f32::MAX;
            for g in 0..3 {
                let c = center(g);
                for i in 0..13 {
                    radius = radius
                        .max(((sim.x[g * 13 + i] - c.0).powi(2) + (sim.y[g * 13 + i] - c.1).powi(2)).sqrt());
                }
                let d = center((g + 1) % 3);
                gap = gap.min(((c.0 - d.0).powi(2) + (c.1 - d.1).powi(2)).sqrt());
            }
            gap / radius
        };
        let mut grouped = Sim::with_groups(41, edges.clone(), &groups);
        run(&mut grouped);
        assert!(measure(&grouped) > 1.8, "groups overlap: {}", measure(&grouped));
        // A wrong `groups` length is ignored rather than trusted.
        let mut plain = Sim::with_groups(41, edges, &[1, 2]);
        run(&mut plain);
        assert!(plain.x.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn nodes_do_not_pile_up() {
        let n = 60;
        let edges: Vec<(usize, usize)> = (1..n).map(|i| (0, i)).collect();
        let mut sim = Sim::new(n, edges);
        run(&mut sim);
        for a in 0..n {
            for b in (a + 1)..n {
                assert!(dist(&sim, a, b) > 4.0, "{a} and {b} overlap");
            }
        }
    }

    #[test]
    fn bad_edges_are_dropped_pins_hold_and_seeds_stick() {
        let mut sim = Sim::new(3, vec![(0, 7), (1, 1), (0, 2)]);
        assert_eq!(sim.edges, vec![(0, 2)]);
        assert_eq!(sim.degree(0), 1);
        sim.pinned = Some(0);
        sim.move_node(0, 500.0, 500.0);
        for _ in 0..50 {
            sim.step();
        }
        assert_eq!((sim.x[0], sim.y[0]), (500.0, 500.0));
        sim.seed(1, f32::NAN, 0.0);
        assert!(sim.x[1].is_finite());
        sim.seed(1, 3.0, 4.0);
        assert_eq!((sim.x[1], sim.y[1]), (3.0, 4.0));
        let mut empty = Sim::new(0, vec![]);
        assert!(empty.is_empty());
        empty.step();
        // Coincident nodes are pushed apart instead of dividing by zero.
        let mut same = Sim::new(3, vec![]);
        for i in 0..3 {
            same.seed(i, 1.0, 1.0);
        }
        run(&mut same);
        assert!(same.x.iter().chain(same.y.iter()).all(|v| v.is_finite()));
        assert!(dist(&same, 0, 1) > 1.0 && dist(&same, 1, 2) > 1.0);
    }

    #[test]
    fn barnes_hut_is_close_to_the_exact_sum() {
        // Deterministic scattered points.
        let n = 400;
        let mut seed = 7u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        let x: Vec<f32> = (0..n).map(|_| rnd() * 600.0 - 300.0).collect();
        let y: Vec<f32> = (0..n).map(|_| rnd() * 600.0 - 300.0).collect();
        let q: Vec<f32> = (0..n).map(|i| 30.0 + (i % 9) as f32 * 5.0).collect();
        let mut tree = QuadTree::default();
        tree.build(&x, &y, &q);
        let (mut worst, mut total) = (0.0f32, 0.0f32);
        for i in 0..n {
            let (mut ex, mut ey) = (0.0f32, 0.0f32);
            for j in 0..n {
                if i == j {
                    continue;
                }
                let (dx, dy) = (x[i] - x[j], y[i] - y[j]);
                let mut d2 = dx * dx + dy * dy;
                if d2 < DISTANCE_MIN2 {
                    d2 = (DISTANCE_MIN2 * d2).sqrt();
                }
                ex += dx * q[j] / d2;
                ey += dy * q[j] / d2;
            }
            let (ax, ay) = tree.repulsion(i, x[i], y[i]);
            let err = ((ax - ex).powi(2) + (ay - ey).powi(2)).sqrt() / (ex * ex + ey * ey).sqrt().max(1.0);
            worst = worst.max(err);
            total += err;
        }
        // Near the middle the exact forces almost cancel, so the relative error
        // of a single node can be larger than the average one.
        assert!(total / (n as f32) < 0.06, "mean approximation error {}", total / n as f32);
        assert!(worst < 0.5, "worst approximation error {worst}");
        // The root holds the total charge.
        assert!((tree.cells[0].charge - q.iter().sum::<f32>()).abs() < 1.0);
    }

    #[test]
    fn quadtree_handles_degenerate_inputs() {
        let mut tree = QuadTree::default();
        tree.build(&[], &[], &[]);
        assert_eq!(tree.repulsion(0, 0.0, 0.0), (0.0, 0.0));
        tree.build(&[5.0], &[5.0], &[10.0]);
        assert_eq!(tree.repulsion(0, 5.0, 5.0), (0.0, 0.0));
        // Many identical points do not recurse forever.
        tree.build(&[1.0; 50], &[1.0; 50], &[10.0; 50]);
        let (fx, fy) = tree.repulsion(3, 1.0, 1.0);
        assert!(fx.is_finite() && fy.is_finite());
        assert!(tree.cells.len() < 200);
    }

    #[test]
    fn local_graph() {
        // 0 - 1 - 2 - 3, and 4 alone.
        let adj = adjacency(5, &[(0, 1), (1, 2), (2, 3)]);
        assert_eq!(neighborhood(&adj, 0, 1), [true, true, false, false, false]);
        assert_eq!(neighborhood(&adj, 0, 2), [true, true, true, false, false]);
        assert_eq!(neighborhood(&adj, 4, 2), [false, false, false, false, true]);
        assert_eq!(neighborhood(&adj, 9, 2), [false; 5]);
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

    #[test]
    fn folder_palette_is_stable_and_distinct() {
        assert_eq!(top_folder("Clients/Boulangerie Martin/brief.md"), "Clients");
        assert_eq!(top_folder("brief.md"), "");
        let folders = ["Clients", "Projets", "Journal", "Idées", "Process", "Ressources", "Équipe"];
        let slots = folder_slots(&folders);
        let mut unique = slots.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), folders.len(), "{slots:?}");
        // Same names, another order: same colors.
        let shuffled = ["Équipe", "Process", "Clients", "Journal", "Ressources", "Projets", "Idées"];
        let again = folder_slots(&shuffled);
        for (i, name) in shuffled.iter().enumerate() {
            let k = folders.iter().position(|f| f == name).unwrap();
            assert_eq!(again[i], slots[k], "{name}");
        }
        // A folder alone gets the slot of its name, whatever else exists.
        assert_eq!(folder_slots(&["Clients"])[0], name_hash("Clients") as usize % HUES.len());
        assert_eq!(folder_slots(&["clients"]), folder_slots(&["Clients"]));
        // Sixteen folders all get a hue of their own; more reuse hues at another shade.
        let many: Vec<String> = (0..40).map(|i| format!("folder {i}")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let first: Vec<usize> = folder_slots(&refs[..16]);
        assert!(first.iter().all(|s| *s < HUES.len()), "{first:?}");
        let mut hues = first.clone();
        hues.sort();
        hues.dedup();
        assert_eq!(hues.len(), 16);
        let all = folder_slots(&refs);
        let mut colors: Vec<String> = all.iter().map(|s| slot_color(*s, true)).collect();
        colors.sort();
        colors.dedup();
        assert_eq!(colors.len(), 40, "every folder has its own color");
        let crowd: Vec<String> = (0..60).map(|i| format!("f{i}")).collect();
        let refs: Vec<&str> = crowd.iter().map(String::as_str).collect();
        assert!(folder_slots(&refs).iter().all(|s| *s < HUES.len() * TIERS));
        assert!(folder_slots(&[]).is_empty());
        // Colors: valid CSS, different per theme and per shade, never the accent hue.
        assert!(slot_color(0, true).starts_with("hsl("));
        assert_ne!(slot_color(0, true), slot_color(0, false));
        assert_ne!(slot_color(3, true), slot_color(3 + HUES.len(), true));
        assert_ne!(slot_color(3, false), slot_color(3 + 2 * HUES.len(), false));
        assert!(HUES.iter().all(|h| !(195..=225).contains(h)));
        let mut unique = HUES.to_vec();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), HUES.len());
    }

    #[test]
    fn labels_avoid_other_nodes_but_not_their_own() {
        let node = |node: usize, x: f32, y: f32| LabelBox {
            node,
            x: x - 5.0,
            y: y - 5.0,
            w: 10.0,
            h: 10.0,
            priority: 0.0,
        };
        // Label of node 0 sits just under node 0; node 1 is in the way of label 2.
        let obstacles = [node(0, 50.0, 4.0), node(1, 230.0, 12.0), node(2, 230.0, -20.0)];
        let placed = place_labels(
            vec![
                label(0, 0.0, 8.0, 100.0, 1.0),
                label(2, 200.0, 8.0, 60.0, 5.0),
                label(3, 400.0, 8.0, 60.0, 0.1),
            ],
            &obstacles,
            10,
        );
        let ids: Vec<usize> = placed.iter().map(|b| b.node).collect();
        assert_eq!(ids, [0, 3], "label 2 would cover node 1");
        // Broken obstacles are ignored.
        let bad = [LabelBox { node: 9, x: f32::NAN, y: 0.0, w: 1.0, h: 1.0, priority: 0.0 }];
        assert_eq!(place_labels(vec![label(0, 0.0, 0.0, 10.0, 1.0)], &bad, 10).len(), 1);
    }

    fn label(node: usize, x: f32, y: f32, w: f32, priority: f32) -> LabelBox {
        LabelBox { node, x, y, w, h: 14.0, priority }
    }

    #[test]
    fn labels_never_overlap_and_priority_wins() {
        let placed = place_labels(
            vec![
                label(0, 0.0, 0.0, 100.0, 1.0),
                label(1, 50.0, 5.0, 100.0, 5.0), // overlaps 0: wins by priority
                label(2, 200.0, 0.0, 80.0, 0.5), // free
                label(3, 149.0, 18.0, 60.0, 0.4), // overlaps 1 by one pixel
                label(4, 500.0, 500.0, f32::NAN, 9.0),
            ],
            &[],
            100,
        );
        let ids: Vec<usize> = placed.iter().map(|b| b.node).collect();
        assert_eq!(ids, [1, 2]);
        for a in 0..placed.len() {
            for b in (a + 1)..placed.len() {
                let (p, q) = (placed[a], placed[b]);
                assert!(!(p.x < q.x + q.w && q.x < p.x + p.w && p.y < q.y + q.h && q.y < p.y + p.h));
            }
        }
    }

    #[test]
    fn labels_dense_grid_keeps_a_non_overlapping_subset() {
        // 400 labels on a 20×20 grid with 30 px spacing: boxes are 60×14.
        let mut all = Vec::new();
        for i in 0..400 {
            all.push(label(i, (i % 20) as f32 * 30.0, (i / 20) as f32 * 10.0, 60.0, (i % 7) as f32));
        }
        let placed = place_labels(all.clone(), &[], 1000);
        assert!(placed.len() > 40 && placed.len() < 200, "{}", placed.len());
        for a in 0..placed.len() {
            for b in (a + 1)..placed.len() {
                let (p, q) = (placed[a], placed[b]);
                assert!(
                    !(p.x < q.x + q.w && q.x < p.x + p.w && p.y < q.y + q.h && q.y < p.y + p.h),
                    "{p:?} {q:?}"
                );
            }
        }
        assert!(placed.windows(2).all(|w| w[0].priority >= w[1].priority));
        assert_eq!(place_labels(all, &[], 5).len(), 5);
        assert!(place_labels(Vec::new(), &[], 5).is_empty());
    }

    #[test]
    fn more_labels_when_zooming_in() {
        let count = |scale: f32| (0..100).filter(|d| label_visible(*d, scale, 1000)).count();
        assert!(count(0.2) < count(0.6) && count(0.6) < count(1.2));
        assert_eq!(count(2.0), 100);
        assert!(label_visible(0, 0.1, 12), "small graphs are fully labeled");
        assert!(!label_visible(2, 0.3, 1000) && label_visible(90, 0.3, 1000));
    }

    #[test]
    fn fit_keeps_labels_inside_the_viewport() {
        let pad = Padding { left: 16.0, top: 50.0, right: 16.0, bottom: 30.0 };
        let (x, y) = (vec![-100.0, 0.0, 120.0], vec![-40.0, 10.0, 60.0]);
        let half = vec![70.0, 20.0, 55.0];
        let (w, h) = (390.0, 700.0);
        let (s, tx, ty) =
            fit_view(&x, &y, &half, Viewport { width: w, height: h, pad, label_below: 16.0, max_scale: 1.8 });
        for i in 0..3 {
            let sx = x[i] * s + tx;
            let sy = y[i] * s + ty;
            assert!(
                sx - half[i] >= pad.left - 1.0 && sx + half[i] <= w - pad.right + 1.0,
                "label {i} clipped: {sx}"
            );
            assert!(sy >= pad.top - 1.0 && sy + 16.0 <= h - pad.bottom + 1.0, "node {i} outside: {sy}");
        }
        // Without labels the same graph may be shown larger.
        let (s0, _, _) = fit_view(
            &x,
            &y,
            &[0.0; 3],
            Viewport { width: w, height: h, pad, label_below: 0.0, max_scale: 10.0 },
        );
        assert!(s0 > s);
        // Degenerate cases.
        assert_eq!(
            fit_view(
                &[],
                &[],
                &[],
                Viewport { width: 100.0, height: 100.0, pad, label_below: 0.0, max_scale: 2.0 }
            )
            .0,
            1.0
        );
        let (s1, tx1, _) = fit_view(
            &[5.0],
            &[5.0],
            &[30.0],
            Viewport { width: w, height: h, pad, label_below: 16.0, max_scale: 1.8 },
        );
        assert!(s1 <= 1.8 && (5.0 * s1 + tx1 - w / 2.0).abs() < 1.0, "a single node is centered");
    }
}
