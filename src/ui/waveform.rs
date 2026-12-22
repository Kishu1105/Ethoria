use std::{f32::consts::TAU, sync::Arc};

use eframe::egui::{
    Mesh, Painter, Rect, TextureHandle,
    epaint::{CircleShape, PreparedDisc, Tessellator, TextureAtlas},
    pos2,
};

use super::theme::{BLACK, WHITE};

/// Decorative, static geometry. Rebuild only when the panel moves, resizes or changes DPI.
#[derive(Default)]
pub struct Waveform {
    cached: Option<(Rect, f32, Arc<Mesh>)>,
    dots: Option<(TextureHandle, Vec<PreparedDisc>)>,
}

impl Waveform {
    pub fn paint(&mut self, painter: &Painter, bounds: Rect) {
        let dpi = painter.ctx().pixels_per_point();
        if let Some((rect, scale, mesh)) = &self.cached
            && *rect == bounds
            && *scale == dpi
        {
            painter.add(Arc::clone(mesh));
            return;
        }
        // Use egui's antialiased discs. A separate tiny atlas keeps UVs stable
        // even when egui expands its font texture to fit new glyphs.
        let (texture, discs) = self.dots.get_or_insert_with(|| {
            let atlas = TextureAtlas::new(DOT_ATLAS_SIZE, Default::default());
            let texture = painter.ctx().load_texture(
                "waveform dots",
                atlas.image().clone(),
                TextureAtlas::texture_options(),
            );
            (texture, atlas.prepared_discs())
        });
        let mut geometry = build(bounds, dpi, discs);
        geometry.texture_id = texture.id();
        let mesh = Arc::new(geometry);
        painter.add(Arc::clone(&mesh));
        self.cached = Some((bounds, dpi, mesh));
    }
}

const DOT_ATLAS_SIZE: [usize; 2] = [1024, 32];

fn build(bounds: Rect, dpi: f32, discs: &[PreparedDisc]) -> Mesh {
    let mut painter = Tessellator::new(dpi, Default::default(), DOT_ATLAS_SIZE, discs.to_vec());
    let mut mesh = Mesh::default();
    let columns = (bounds.width() / 6.).round().max(1.) as usize;
    for column in 0..=columns {
        let x = column as f32 / columns as f32;
        let fade = (x * 4.).min(1.) * ((1.08 - x) * 4.).min(1.);
        let envelope = 0.4 + 0.6 * (-(x - 0.67).powi(2) * 19.).exp();
        for row in 0..=18 {
            let depth = row as f32 / 18.;
            let phase = TAU * (1.78 * x - 0.12 + 0.23 * (depth - 0.5));
            let wave = phase.sin() * envelope * 0.3;
            let y = 0.5 - wave + (depth - 0.5) * 0.34;
            let center = pos2(
                bounds.left() + x * bounds.width(),
                bounds.top() + y * bounds.height(),
            );
            let intensity = fade * (0.23 + 0.77 * depth);
            let dot = CircleShape::filled(
                center,
                0.85 + depth * 0.8,
                BLACK.lerp_to_gamma(WHITE, intensity),
            );
            painter.tessellate_circle(dot, &mut mesh);
        }
    }
    mesh
}
