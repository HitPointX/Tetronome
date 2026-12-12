//! Antialiased triangle meshes.
//!
//! Every shape gets a one-pixel fringe whose alpha falls to zero, so edges
//! land on fractional pixel positions and motion stays smooth even at the
//! 0.04 degree-per-frame speeds of a ten-second swing. The output is plain
//! coloured triangles, which any renderer (here SDL's geometry API) can draw.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn grey(l: f32) -> Self {
        Self { r: l, g: l, b: l, a: 1.0 }
    }

    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self { a: self.a * a, ..self }
    }

    /// Mix toward `other` by `t` (0 = self, 1 = other), alpha included.
    pub fn lerp(self, other: Color, t: f32) -> Self {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Self { r: m(self.r, other.r), g: m(self.g, other.g), b: m(self.b, other.b), a: m(self.a, other.a) }
    }

    /// Luma (Rec. 709 weights on the sRGB values): the grey level a colour
    /// desaturates to, used to build the stopped palette.
    pub fn luminance(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    /// WCAG 2 relative luminance: sRGB linearised, then weighted. Alpha is
    /// ignored; composite with [`Color::over`] first.
    pub fn relative_luminance(self) -> f32 {
        let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// This colour composited over an opaque backdrop.
    pub fn over(self, backdrop: Color) -> Color {
        Color { a: 1.0, ..backdrop.lerp(Color { a: 1.0, ..self }, self.a) }
    }
}

/// WCAG 2 contrast ratio between two opaque colours, 1 to 21. It depends on
/// luminance alone, so a pair that passes still reads in greyscale and under
/// every colour-vision deficiency.
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let (la, lb) = (a.relative_luminance(), b.relative_luminance());
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    pub color: Color,
}

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<i32>,
}

/// Width of the antialiasing fringe, in pixels.
const FRINGE: f32 = 1.0;

impl Mesh {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    fn push(&mut self, x: f32, y: f32, color: Color) -> i32 {
        self.vertices.push(Vertex { x, y, color });
        (self.vertices.len() - 1) as i32
    }

    fn tri(&mut self, a: i32, b: i32, c: i32) {
        self.indices.extend_from_slice(&[a, b, c]);
    }

    fn quad(&mut self, a: i32, b: i32, c: i32, d: i32) {
        self.tri(a, b, c);
        self.tri(a, c, d);
    }

    /// A straight segment of `width` pixels with antialiased sides and ends.
    pub fn line(&mut self, (x0, y0): (f32, f32), (x1, y1): (f32, f32), width: f32, color: Color) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt();
        if len <= f32::EPSILON || color.a <= 0.0 {
            return;
        }
        let (ux, uy) = (dx / len, dy / len);
        let (nx, ny) = (-uy, ux);

        // Lines thinner than the fringe fade instead of shrinking further.
        let half = width / 2.0;
        let inner = (half - FRINGE / 2.0).max(0.0);
        let outer = half.max(FRINGE / 2.0) + FRINGE / 2.0;
        let core = color.with_alpha((width / FRINGE).min(1.0));
        let clear = core.with_alpha(0.0);

        // Core pulled in by half the fringe at the ends, outer pushed out.
        let h = FRINGE / 2.0;
        let at =
            |(bx, by): (f32, f32), along: f32, side: f32| (bx + ux * along + nx * side, by + uy * along + ny * side);
        let (p0, p1) = ((x0, y0), (x1, y1));
        let v = |m: &mut Mesh, (x, y): (f32, f32), c: Color| m.push(x, y, c);
        let i0 = v(self, at(p0, h, inner), core);
        let i1 = v(self, at(p1, -h, inner), core);
        let i2 = v(self, at(p1, -h, -inner), core);
        let i3 = v(self, at(p0, h, -inner), core);
        let o0 = v(self, at(p0, -h, outer), clear);
        let o1 = v(self, at(p1, h, outer), clear);
        let o2 = v(self, at(p1, h, -outer), clear);
        let o3 = v(self, at(p0, -h, -outer), clear);

        self.quad(i0, i1, i2, i3);
        self.quad(o0, o1, i1, i0);
        self.quad(o1, o2, i2, i1);
        self.quad(o2, o3, i3, i2);
        self.quad(o3, o0, i0, i3);
    }

    /// A filled circle with an antialiased rim.
    pub fn disc(&mut self, (cx, cy): (f32, f32), radius: f32, color: Color) {
        if radius <= 0.0 || color.a <= 0.0 {
            return;
        }
        let segments = ((radius * 1.5) as usize).clamp(12, 96);
        let inner = (radius - FRINGE / 2.0).max(0.0);
        let outer = radius + FRINGE / 2.0;
        let clear = color.with_alpha(0.0);
        let centre = self.push(cx, cy, color);
        let first = self.vertices.len() as i32;
        for i in 0..segments {
            let t = i as f32 / segments as f32 * std::f32::consts::TAU;
            let (s, c) = t.sin_cos();
            self.push(cx + c * inner, cy + s * inner, color);
            self.push(cx + c * outer, cy + s * outer, clear);
        }
        for i in 0..segments as i32 {
            let j = (i + 1) % segments as i32;
            let (ai, ao) = (first + 2 * i, first + 2 * i + 1);
            let (bi, bo) = (first + 2 * j, first + 2 * j + 1);
            self.tri(centre, ai, bi);
            self.quad(ai, ao, bo, bi);
        }
    }

    /// A circular arc stroke from angle `a0` to `a1` (radians, 0 = up,
    /// clockwise positive), built from short antialiased segments.
    pub fn arc(&mut self, centre: (f32, f32), radius: f32, a0: f32, a1: f32, width: f32, color: Color) {
        let span = (a1 - a0).abs() * radius;
        let steps = ((span / 6.0).ceil() as usize).max(1);
        let mut prev = polar(centre, radius, a0);
        for i in 1..=steps {
            let p = polar(centre, radius, a0 + (a1 - a0) * i as f32 / steps as f32);
            self.line(prev, p, width, color);
            prev = p;
        }
    }
}

/// Axis-aligned rectangle in board units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn centre(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn scaled(&self, k: f32) -> Rect {
        Rect { x: self.x * k, y: self.y * k, w: self.w * k, h: self.h * k }
    }
}

impl Mesh {
    /// A filled rectangle with antialiased edges: a horizontal stroke as tall
    /// as the rectangle.
    pub fn rect(&mut self, r: Rect, color: Color) {
        let y = r.y + r.h / 2.0;
        self.line((r.x, y), (r.x + r.w, y), r.h, color);
    }
}

/// Point at `radius` from `centre` along `angle` (0 = straight up, clockwise
/// positive), in y-down screen coordinates.
pub fn polar((cx, cy): (f32, f32), radius: f32, angle: f32) -> (f32, f32) {
    let (s, c) = angle.sin_cos();
    (cx + s * radius, cy - c * radius)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_has_core_and_clear_fringe() {
        let mut m = Mesh::default();
        m.line((0.0, 0.0), (10.0, 0.0), 3.0, Color::grey(1.0));
        assert_eq!(m.vertices.len(), 8);
        assert_eq!(m.triangle_count(), 10);
        let (core, fringe) = m.vertices.split_at(4);
        assert!(core.iter().all(|v| v.color.a == 1.0 && v.y.abs() == 1.0));
        assert!(fringe.iter().all(|v| v.color.a == 0.0 && v.y.abs() == 2.0));
        // Ends: core pulled in by half the fringe, outer pushed out by half.
        assert!(core.iter().all(|v| v.x == 0.5 || v.x == 9.5));
        assert!(fringe.iter().all(|v| v.x == -0.5 || v.x == 10.5));
    }

    #[test]
    fn hairlines_fade_rather_than_vanish() {
        let mut m = Mesh::default();
        m.line((0.0, 0.0), (10.0, 0.0), 0.5, Color::grey(1.0));
        assert!(m.vertices[..4].iter().all(|v| v.color.a == 0.5 && v.y == 0.0));
    }

    #[test]
    fn degenerate_and_transparent_shapes_are_skipped() {
        let mut m = Mesh::default();
        m.line((1.0, 1.0), (1.0, 1.0), 2.0, Color::grey(1.0));
        m.line((0.0, 0.0), (5.0, 0.0), 2.0, Color::grey(1.0).with_alpha(0.0));
        m.disc((0.0, 0.0), 0.0, Color::grey(1.0));
        assert_eq!(m.triangle_count(), 0);
    }

    #[test]
    fn indices_stay_in_bounds() {
        let mut m = Mesh::default();
        m.line((0.0, 0.0), (3.0, 4.0), 2.0, Color::grey(0.5));
        m.disc((5.0, 5.0), 8.0, Color::grey(0.5));
        m.arc((0.0, 0.0), 100.0, -0.5, 0.5, 1.0, Color::grey(0.5));
        assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()));
        assert_eq!(m.indices.len() % 3, 0);
    }

    #[test]
    fn rect_fill_covers_its_bounds() {
        let mut m = Mesh::default();
        m.rect(Rect { x: 10.0, y: 20.0, w: 30.0, h: 8.0 }, Color::grey(1.0));
        let core = &m.vertices[..4];
        assert!(core.iter().all(|v| (v.y - 20.5).abs() < 1e-5 || (v.y - 27.5).abs() < 1e-5));
        assert!(Rect { x: 0.0, y: 0.0, w: 2.0, h: 2.0 }.contains(1.0, 1.0));
        assert!(!Rect { x: 0.0, y: 0.0, w: 2.0, h: 2.0 }.contains(2.0, 1.0));
    }

    #[test]
    fn contrast_matches_wcag_reference_values() {
        let (black, white) = (Color::grey(0.0), Color::grey(1.0));
        assert!((contrast_ratio(black, white) - 21.0).abs() < 1e-3);
        assert_eq!(contrast_ratio(white, white), 1.0);
        // #777777 on white is the classic 4.48:1.
        assert!((contrast_ratio(Color::grey(0x77 as f32 / 255.0), white) - 4.48).abs() < 0.01);
        let half_black = Color { a: 0.5, ..black };
        assert_eq!(half_black.over(white), Color::grey(0.5));
    }

    #[test]
    fn polar_zero_is_up() {
        let (x, y) = polar((10.0, 10.0), 5.0, 0.0);
        assert!((x - 10.0).abs() < 1e-6 && (y - 5.0).abs() < 1e-6);
        let (x, _) = polar((10.0, 10.0), 5.0, std::f32::consts::FRAC_PI_2);
        assert!((x - 15.0).abs() < 1e-5);
    }
}
