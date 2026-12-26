use eframe::egui::{Color32, IconData, Painter, Pos2, Rect, Stroke, StrokeKind, vec2};

use super::theme::{BLACK, WHITE};

// The same seven-column mark is used in the sidebar and the native window icon.
const MARK: [&str; 9] = [
    "...#...", "...#...", "...#...", "#..#..#", ".#.#.#.", "..###..", "...#...", ".......",
    "#######",
];

fn dots() -> impl Iterator<Item = (i32, i32)> {
    MARK.iter().enumerate().flat_map(|(row, line)| {
        line.bytes().enumerate().filter_map(move |(column, cell)| {
            (cell == b'#').then_some((column as i32 - 3, row as i32 - 4))
        })
    })
}

pub fn logo(p: &Painter, center: Pos2, spacing: f32, color: Color32) {
    for (x, y) in dots() {
        p.circle_filled(
            center + vec2(x as f32, y as f32) * spacing,
            spacing * 0.395,
            color,
        );
    }
}

pub fn window_icon() -> IconData {
    const SIDE: i32 = 64;
    let mut rgba = BLACK.to_array().repeat((SIDE * SIDE) as usize);
    for (col, row) in dots() {
        for y in -2..=2 {
            for x in -2..=2 {
                if x * x + y * y <= 5 {
                    let i = ((32 + 6 * row + y) * SIDE + 32 + 6 * col + x) as usize * 4;
                    rgba[i..i + 4].copy_from_slice(&WHITE.to_array());
                }
            }
        }
    }
    IconData {
        rgba,
        width: SIDE as u32,
        height: SIDE as u32,
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    High,
    Low,
    Gauge,
    More,
    Down,
    Stop,
    Retry,
    Gear,
    Disc,
    File,
    Grid,
    Queue,
    Download,
    Pause,
    Play,
    Check,
    Box,
    Archive,
    Zip,
    Video,
    Document,
    Sun,
    Moon,
    Search,
    Plus,
    Close,
    Folder,
    Normal,
    Warp,
}

impl Icon {
    /// Stroke icons share a 20-point grid with the origin at the center.
    pub fn paint(self, p: &Painter, center: Pos2, color: Color32) {
        self.draw(p, center, color, 1.);
    }
    pub fn draw(self, p: &Painter, center: Pos2, color: Color32, scale: f32) {
        let stroke = Stroke::new(1.5 * scale.sqrt(), color);
        let pt = |x: f32, y: f32| center + vec2(x, y) * scale;
        let line = |x, y, u, v| {
            p.line_segment([pt(x, y), pt(u, v)], stroke);
        };
        let path = |points: &[(f32, f32)]| {
            for pair in points.windows(2) {
                let [(x, y), (u, v)] = [pair[0], pair[1]];
                line(x, y, u, v);
            }
        };
        let outline = |x, y, w, h, radius: u8| {
            p.rect_stroke(
                Rect::from_min_size(pt(x, y), vec2(w, h) * scale),
                radius,
                stroke,
                StrokeKind::Middle,
            );
        };
        match self {
            Self::High | Self::Low => {
                let dir = if matches!(self, Self::High) { -1. } else { 1. };
                line(0., -6. * dir, 0., 6. * dir);
                path(&[(-5., dir), (0., 6. * dir), (5., dir)]);
            }
            Self::Gauge => {
                path(&[
                    (-7., 5.),
                    (-8., 2.),
                    (-7., -2.),
                    (-4., -5.),
                    (0., -6.),
                    (4., -5.),
                    (7., -2.),
                    (8., 2.),
                    (7., 5.),
                ]);
                line(0., 3., 4., -2.);
                p.circle_filled(pt(0., 3.), 1.6, color);
            }
            Self::More => {
                for x in [-5., 0., 5.] {
                    p.circle_filled(pt(x, 0.), 1.45, color);
                }
            }
            Self::Down => path(&[(-5., -2.), (0., 3.), (5., -2.)]),
            Self::Stop => {
                p.rect_filled(Rect::from_center_size(center, vec2(11., 11.)), 2, color);
            }
            Self::Disc => {
                for r in [8., 2.] {
                    p.circle_stroke(center, r * scale, stroke);
                }
                line(3., -3., 4.5, -4.5);
            }
            Self::Gear => {
                for r in [6.3, 2.2] {
                    p.circle_stroke(center, r, stroke);
                }
                for i in 0..8 {
                    let d = eframe::egui::Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                    p.line_segment([center + d * 6., center + d * 8.8], Stroke::new(2.4, color));
                }
            }
            Self::Retry => {
                for i in 0..19 {
                    let at = |j: i32| center + eframe::egui::Vec2::angled(j as f32 * 0.275) * 7.;
                    p.line_segment([at(i), at(i + 1)], stroke);
                }
                path(&[(2., -9.), (5., -6.), (1., -3.)]);
            }
            Self::Queue => {
                for y in [-6., 0., 6.] {
                    p.circle_filled(pt(-7., y), 1.15, color);
                    line(-3., y, 8., y);
                }
            }
            Self::Play => {
                p.add(eframe::egui::Shape::convex_polygon(
                    vec![pt(-5., -7.), pt(7., 0.), pt(-5., 7.)],
                    color,
                    Stroke::NONE,
                ));
            }
            Self::Grid => {
                for x in [-7.0, 1.5] {
                    for y in [-7.0, 1.5] {
                        outline(x, y, 5.5, 5.5, 1);
                    }
                }
            }
            Self::Download => {
                line(0., -7., 0., 3.);
                path(&[(-4., -1.), (0., 3.), (4., -1.)]);
                line(-6., 7., 6., 7.);
            }
            Self::Pause | Self::Check => {
                p.circle_stroke(center, 7.5, stroke);
                if matches!(self, Self::Pause) {
                    line(-2., -2.5, -2., 2.5);
                    line(2., -2.5, 2., 2.5);
                } else {
                    path(&[(-3.5, 0.), (-1., 2.6), (3.5, -2.5)]);
                }
            }
            Self::Box => {
                path(&[
                    (0., -8.),
                    (7., -4.),
                    (7., 4.),
                    (0., 8.),
                    (-7., 4.),
                    (-7., -4.),
                    (0., -8.),
                ]);
                path(&[(-7., -4.), (0., 0.), (7., -4.)]);
                line(0., 0., 0., 8.);
            }
            Self::Archive => {
                outline(-8., -7., 16., 4., 1);
                path(&[(-6.5, -3.), (-6.5, 6.), (6.5, 6.), (6.5, -3.)]);
                line(-2., 0.5, 2., 0.5);
            }
            Self::Zip | Self::Document | Self::File => {
                path(&[
                    (-6., -7.5),
                    (2., -7.5),
                    (6., -3.5),
                    (6., 7.5),
                    (-6., 7.5),
                    (-6., -7.5),
                ]);
                path(&[(2., -7.5), (2., -3.5), (6., -3.5)]);
                if matches!(self, Self::Zip) {
                    for (i, x) in [-2., -0.5, -2., -0.5].into_iter().enumerate() {
                        let y = -5.5 + 2.0 * i as f32;
                        line(x, y, x + 1., y);
                    }
                    outline(-2., 2.5, 2.5, 2., 1);
                } else if matches!(self, Self::Document) {
                    line(-3., 0., 3., 0.);
                    line(-3., 3.5, 1., 3.5);
                }
            }
            Self::Video => {
                outline(-8., -6., 16., 12., 2);
                path(&[(-1.5, -2.5), (2.5, 0.), (-1.5, 2.5), (-1.5, -2.5)]);
            }
            Self::Sun => {
                p.circle_stroke(center, 3.7, stroke);
                for dir in [
                    vec2(1., 0.),
                    vec2(0., 1.),
                    vec2(0.707, 0.707),
                    vec2(0.707, -0.707),
                ] {
                    for sign in [-1., 1.] {
                        p.line_segment(
                            [center + dir * sign * 6., center + dir * sign * 8.],
                            stroke,
                        );
                    }
                }
            }
            Self::Moon => {
                for points in [
                    [pt(-2., -7.), pt(-5., 1.), pt(2., 4.), pt(7., 2.)],
                    [pt(7., 2.), pt(4., 11.), pt(-7., 8.), pt(-7., 0.)],
                    [pt(-7., 0.), pt(-7., -3.), pt(-5., -6.), pt(-2., -7.)],
                ] {
                    p.add(eframe::egui::epaint::CubicBezierShape::from_points_stroke(
                        points,
                        false,
                        Color32::TRANSPARENT,
                        stroke,
                    ));
                }
            }
            Self::Search => {
                p.circle_stroke(pt(-1.5, -1.5), 5.9, stroke);
                line(3., 3., 7.5, 7.5);
            }
            Self::Plus => {
                line(-6., 0., 6., 0.);
                line(0., -6., 0., 6.);
            }
            Self::Close => {
                line(-4.5, -4.5, 4.5, 4.5);
                line(4.5, -4.5, -4.5, 4.5);
            }
            Self::Folder => {
                path(&[
                    (-8., -5.5),
                    (-2., -5.5),
                    (0., -3.5),
                    (8., -3.5),
                    (8., 6.),
                    (-8., 6.),
                    (-8., -5.5),
                ]);
                line(-8., -1., 8., -1.);
            }
            Self::Normal => {
                for (x, y) in [(-5., 2.), (-1.5, -2.), (2., -5.), (5.5, 0.)] {
                    line(x, y, x, 5.);
                }
            }
            Self::Warp => {
                // Mirror one pair of streaks on the shared 20-point grid.
                // Each streak is one capsule, with finer caps at high pixel densities.
                let steps = if stroke.width * p.ctx().pixels_per_point() > 4. {
                    12
                } else {
                    4
                };
                let turn =
                    eframe::egui::emath::Rot2::from_angle(std::f32::consts::PI / steps as f32);
                for sx in [-1., 1.] {
                    for sy in [-1., 1.] {
                        for (x, y, u, v) in [(9., 6.9, 2., 3.), (6.7, 2., 3.1, 1.25)] {
                            let a = pt(sx * x, sy * y);
                            let b = pt(sx * u, sy * v);
                            let axis = (b - a).normalized();
                            let normal = vec2(-axis.y, axis.x) * (stroke.width * 0.5);
                            let mut points = Vec::with_capacity(2 * (steps + 1));
                            for (end, mut offset) in [(a, normal), (b, -normal)] {
                                for _ in 0..=steps {
                                    points.push(end + offset);
                                    offset = turn * offset;
                                }
                            }
                            p.add(eframe::egui::Shape::convex_polygon(
                                points,
                                color,
                                Stroke::NONE,
                            ));
                        }
                    }
                }
            }
        }
    }
}
