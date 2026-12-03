//! Server-side Barnes–Hut ForceAtlas2-ish layout for the whole-store graph.
//!
//! Ported from the Step-0 prototype (`.tmp/drafts/proto-knn/layout.rs`):
//! 4000 × 4000 world, `THETA = 0.9`, quadtree repulsion, edge attraction,
//! centre gravity, per-axis force clamp. Pure: the only entropy is the caller's
//! `seeds`, and the inline xorshift64 below is fixed-seed.

/// The square world extent (world units).
const WIDTH: f32 = 4000.0;
/// The Barnes–Hut opening angle.
const THETA: f32 = 0.9;

/// One node's laid-out position.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    pub xs: Vec<f32>,
    pub ys: Vec<f32>,
}

/// Deterministic initial positions: inline xorshift64, fixed seed, index order.
pub fn seeds(n: usize) -> Vec<(f32, f32)> {
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / 8_388_608.0
    };
    (0..n).map(|_| (next() * WIDTH, next() * WIDTH)).collect()
}

struct Quad {
    mass: f32,
    x: f32,
    y: f32,
    kids: [i32; 4],
    point: i32,
}

impl Quad {
    fn empty() -> Self {
        Self {
            mass: 0.0,
            x: 0.0,
            y: 0.0,
            kids: [-1; 4],
            point: -1,
        }
    }
}

fn build(xs: &[f32], ys: &[f32]) -> Vec<Quad> {
    let n = xs.len();
    let mut tree = vec![Quad::empty()];
    for i in 0..n {
        let (mut node, mut cx, mut cy, mut half) = (0usize, WIDTH / 2.0, WIDTH / 2.0, WIDTH / 2.0);
        loop {
            if tree[node].kids == [-1; 4] && tree[node].point == -1 {
                tree[node].point = i as i32;
                break;
            }
            if tree[node].kids == [-1; 4] {
                let p = tree[node].point;
                tree[node].point = -1;
                let q = (p as usize).min(n - 1);
                let idx = ((xs[q] > cx) as usize) | (((ys[q] > cy) as usize) << 1);
                let child = tree.len() as i32;
                let mut leaf = Quad::empty();
                leaf.point = p;
                tree.push(leaf);
                tree[node].kids = [-2; 4];
                tree[node].kids[idx] = child;
            }
            let idx = ((xs[i] > cx) as usize) | (((ys[i] > cy) as usize) << 1);
            let child = tree[node].kids[idx];
            if child < 0 {
                let next = tree.len() as i32;
                let mut leaf = Quad::empty();
                leaf.point = i as i32;
                tree.push(leaf);
                tree[node].kids[idx] = next;
                break;
            }
            half /= 2.0;
            if half < 0.01 {
                // ponytail: duplicate coordinates can never be separated; one
                // of the two points is dropped from this iteration's repulsion.
                break;
            }
            cx += if xs[i] > cx { half } else { -half };
            cy += if ys[i] > cy { half } else { -half };
            node = child as usize;
        }
    }
    // Aggregate mass and centroid bottom-up (children follow their parent).
    for k in (0..tree.len()).rev() {
        let mass = if tree[k].point >= 0 {
            1.0
        } else {
            tree[k]
                .kids
                .iter()
                .filter(|child| **child >= 0)
                .map(|child| tree[*child as usize].mass)
                .sum()
        };
        let (mut sx, mut sy) = (0.0, 0.0);
        if tree[k].point >= 0 {
            let p = tree[k].point as usize;
            sx = xs[p];
            sy = ys[p];
        } else {
            for child in tree[k].kids {
                if child >= 0 {
                    let child = &tree[child as usize];
                    sx += child.x * child.mass;
                    sy += child.y * child.mass;
                }
            }
        }
        tree[k].mass = mass;
        if mass > 0.0 {
            tree[k].x = sx / mass;
            tree[k].y = sy / mass;
        }
    }
    tree
}

fn repulse(tree: &[Quad], i: usize, xs: &[f32], ys: &[f32], out: &mut (f32, f32)) {
    let mut stack: Vec<(usize, f32)> = vec![(0, WIDTH)];
    let (x, y) = (xs[i], ys[i]);
    while let Some((idx, size)) = stack.pop() {
        let node = &tree[idx];
        if node.mass == 0.0 {
            continue;
        }
        let dx = x - node.x;
        let dy = y - node.y;
        let d2 = dx * dx + dy * dy + 1.0;
        let d = d2.sqrt();
        let leaf = node.point >= 0;
        if leaf {
            if node.point as usize == i {
                continue;
            }
            let force = 1.0 / d2;
            out.0 += dx / d * force;
            out.1 += dy / d * force;
        } else if size / d < THETA {
            let force = node.mass / d2;
            out.0 += dx / d * force;
            out.1 += dy / d * force;
        } else {
            for child in node.kids {
                if child >= 0 {
                    stack.push((child as usize, size / 2.0));
                }
            }
        }
    }
}

/// Lays out `n` nodes with the given flat `(source, target)` edges.
///
/// Asserts `seeds.len() == n`. After the loop every non-finite coordinate is
/// clamped to `0.0`, so the payload can never serialise a `null` position.
pub fn layout(n: usize, edges: &[u32], seeds: &[(f32, f32)], iterations: u32) -> Layout {
    assert_eq!(seeds.len(), n, "layout seeds length must equal n");
    let mut xs: Vec<f32> = seeds.iter().map(|seed| seed.0).collect();
    let mut ys: Vec<f32> = seeds.iter().map(|seed| seed.1).collect();
    if n == 0 {
        return Layout { xs, ys };
    }

    let pairs: Vec<(usize, usize)> = edges
        .chunks(2)
        .filter(|pair| pair.len() == 2)
        .map(|pair| (pair[0] as usize, pair[1] as usize))
        .filter(|pair| pair.0 < n && pair.1 < n)
        .collect();

    for _ in 0..iterations {
        let tree = build(&xs, &ys);
        let mut fx = vec![0.0f32; n];
        let mut fy = vec![0.0f32; n];
        for i in 0..n {
            let mut force = (0.0f32, 0.0f32);
            repulse(&tree, i, &xs, &ys, &mut force);
            fx[i] += force.0 * 0.001;
            fy[i] += force.1 * 0.001;
        }
        for &(a, b) in &pairs {
            let dx = xs[b] - xs[a];
            let dy = ys[b] - ys[a];
            fx[a] += dx * 0.01;
            fy[a] += dy * 0.01;
            fx[b] -= dx * 0.01;
            fy[b] -= dy * 0.01;
        }
        for i in 0..n {
            let gravity_x = 0.01 * (xs[i] - WIDTH / 2.0);
            let gravity_y = 0.01 * (ys[i] - WIDTH / 2.0);
            xs[i] += (fx[i] - gravity_x).clamp(-50.0, 50.0);
            ys[i] += (fy[i] - gravity_y).clamp(-50.0, 50.0);
        }
    }

    for value in xs.iter_mut().chain(ys.iter_mut()) {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    Layout { xs, ys }
}
