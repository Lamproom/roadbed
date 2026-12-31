use niri_config::{BlockOutFrom, CornerRadius};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::Color32F;
use smithay::utils::{Logical, Rectangle};

use crate::animation::{Animation, Clock, Curve};
use crate::layer::mapped::LayerSurfaceRenderElement;
use crate::layer::MappedLayer;
use crate::render_helpers::background_effect::{BackgroundEffectElement, RenderParams};
use crate::render_helpers::blur::BlurOptions;
use crate::render_helpers::framebuffer_effect::FramebufferEffect;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use crate::render_helpers::RenderCtx;

/// Returns true when a layer rule opts into Roadbed's unified scrim fade.
pub fn uses_scrim_fade(effect: &niri_config::BackgroundEffect) -> bool {
    effect.tint.is_some()
        || effect.fade_in_ms.is_some_and(|ms| ms > 0)
        || effect.fade_out_ms.is_some_and(|ms| ms > 0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrimSpec {
    pub geometry: Rectangle<f64, Logical>,
    pub scale: f64,
    pub corner_radius: CornerRadius,
    pub blur_options: Option<BlurOptions>,
    pub noise: f32,
    pub saturation: f32,
    pub tint: Option<Color32F>,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
    pub block_out_from: Option<BlockOutFrom>,
}

impl ScrimSpec {
    pub fn is_visible(&self) -> bool {
        self.blur_options.is_some() || self.tint.is_some()
    }

    pub fn from_layer(
        mapped: &MappedLayer,
        geo: Rectangle<i32, Logical>,
        scale: f64,
        blur_config: niri_config::Blur,
    ) -> Self {
        let rules = mapped.rules();
        let eff = rules.background_effect;

        let blur = eff.blur == Some(true) && !blur_config.off;
        let blur_options = blur.then(|| BlurOptions {
            passes: eff.passes.unwrap_or(blur_config.passes),
            offset: eff.offset.unwrap_or(blur_config.offset),
        });
        let noise = eff
            .noise
            .unwrap_or(if blur { blur_config.noise } else { 0. }) as f32;
        let saturation =
            eff.saturation
                .unwrap_or(if blur { blur_config.saturation } else { 1. }) as f32;
        let tint = eff.tint.filter(|c| c.a > 0.0).map(Color32F::from);

        let loc = geo
            .loc
            .to_f64()
            .to_physical_precise_round(scale)
            .to_logical(scale);
        let size = geo
            .size
            .to_f64()
            .to_physical_precise_round(scale)
            .to_logical(scale);

        Self {
            geometry: Rectangle::new(loc, size),
            scale,
            corner_radius: rules.geometry_corner_radius.unwrap_or_default(),
            blur_options,
            noise,
            saturation,
            tint,
            fade_in_ms: eff.fade_in_ms.unwrap_or(0),
            fade_out_ms: eff.fade_out_ms.unwrap_or(0),
            block_out_from: rules.block_out_from,
        }
    }
}

/// Per-output unified scrim combining backdrop blur and tint under one fade curve.
#[derive(Debug)]
pub struct OutputScrim {
    clock: Clock,
    target_active: bool,
    spec: Option<ScrimSpec>,
    anim: Option<Animation>,
    nonxray: FramebufferEffect,
    tint_buffer: SolidColorBuffer,
    last_blur_options: Option<BlurOptions>,
    last_noise: f32,
    last_saturation: f32,
    last_corner_radius: CornerRadius,
}

impl OutputScrim {
    pub fn new(clock: Clock) -> Self {
        Self {
            clock,
            target_active: false,
            spec: None,
            anim: None,
            nonxray: FramebufferEffect::new(),
            tint_buffer: SolidColorBuffer::new((0., 0.), Color32F::TRANSPARENT),
            last_blur_options: None,
            last_noise: 0.,
            last_saturation: 1.,
            last_corner_radius: CornerRadius::default(),
        }
    }

    pub fn progress(&self) -> f32 {
        if let Some(anim) = &self.anim {
            anim.clamped_value().clamp(0.0, 1.0) as f32
        } else if self.target_active {
            1.0
        } else {
            0.0
        }
    }

    /// Reconciles the output's scrim state with the topmost active overlay scrim layer.
    ///
    /// Returns true if a redraw should be queued.
    pub fn sync(&mut self, active: Option<ScrimSpec>, fallback_fade_out_ms: Option<u32>) -> bool {
        if let Some(spec) = active.filter(ScrimSpec::is_visible) {
            let prev_spec = self.spec;
            let was_active = self.target_active;
            let cur = f64::from(self.progress());

            self.spec = Some(spec);
            self.target_active = true;

            if !was_active {
                if spec.fade_in_ms == 0 || (1.0 - cur).abs() < 1e-4 {
                    self.anim = None;
                } else {
                    let dur = ((spec.fade_in_ms as f64) * (1.0 - cur)).round().max(1.0) as u64;
                    self.anim = Some(Animation::ease(
                        self.clock.clone(),
                        cur,
                        1.0,
                        0.,
                        dur,
                        Curve::EaseOutCubic,
                    ));
                }
            }

            return !was_active || prev_spec != Some(spec);
        }

        let incoming_fade_out = active.map(|s| s.fade_out_ms).or(fallback_fade_out_ms);
        let was_active = self.target_active;
        let cur = f64::from(self.progress());

        self.target_active = false;

        if was_active {
            let fade_out_ms = incoming_fade_out
                .or_else(|| self.spec.map(|s| s.fade_out_ms))
                .unwrap_or(0);
            if fade_out_ms == 0 || cur <= 1e-4 || self.spec.is_none() {
                self.anim = None;
                self.spec = None;
            } else {
                let dur = ((fade_out_ms as f64) * cur).round().max(1.0) as u64;
                self.anim = Some(Animation::ease(
                    self.clock.clone(),
                    cur,
                    0.0,
                    0.,
                    dur,
                    Curve::EaseOutCubic,
                ));
            }
        }

        was_active
    }

    pub fn advance_animations(&mut self) {
        if self.anim.as_ref().is_some_and(Animation::is_done) {
            self.anim = None;
            if !self.target_active {
                self.spec = None;
            }
        }
    }

    pub fn are_animations_ongoing(&self) -> bool {
        self.anim.is_some()
    }

    pub fn update_render_elements(&mut self) {
        let Some(spec) = self.spec else {
            return;
        };

        self.tint_buffer.update(
            spec.geometry.size,
            spec.tint.unwrap_or(Color32F::TRANSPARENT),
        );

        if self.last_blur_options != spec.blur_options
            || self.last_noise != spec.noise
            || self.last_saturation != spec.saturation
            || self.last_corner_radius != spec.corner_radius
        {
            self.last_blur_options = spec.blur_options;
            self.last_noise = spec.noise;
            self.last_saturation = spec.saturation;
            self.last_corner_radius = spec.corner_radius;
            self.nonxray.damage();
        }
    }

    pub fn render<R: NiriRenderer>(
        &self,
        ctx: RenderCtx<R>,
        push: &mut dyn FnMut(LayerSurfaceRenderElement<R>),
    ) {
        let Some(spec) = self.spec else {
            return;
        };
        if ctx.target.should_hide(spec.block_out_from) {
            return;
        }
        let progress = self.progress();
        if progress <= 0.001 {
            return;
        }

        // Front-to-back order: tint sits above the blurred backdrop, both below overlay panels.
        if spec.tint.is_some() {
            let elem = SolidColorRenderElement::from_buffer(
                &self.tint_buffer,
                spec.geometry.loc,
                progress,
                Kind::Unspecified,
            );
            push(elem.into());
        }

        if spec.blur_options.is_some() {
            let mut params = RenderParams {
                geometry: spec.geometry,
                subregion: None,
                clip: Some((spec.geometry, spec.corner_radius)),
                scale: spec.scale,
            };
            params.fit_clip_radius();
            let elem = self.nonxray.render(
                None,
                params,
                spec.blur_options,
                spec.noise,
                spec.saturation,
                progress,
            );
            push(BackgroundEffectElement::from(elem).into());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn sample_spec(blur: bool, tint_alpha: f32, fade_in_ms: u32, fade_out_ms: u32) -> ScrimSpec {
        ScrimSpec {
            geometry: Rectangle::new((0., 0.).into(), (1920., 1080.).into()),
            scale: 1.,
            corner_radius: CornerRadius::default(),
            blur_options: blur.then_some(BlurOptions {
                passes: 2,
                offset: 3.,
            }),
            noise: 0.02,
            saturation: 1.5,
            tint: (tint_alpha > 0.).then(|| Color32F::new(0., 0., 0., tint_alpha)),
            fade_in_ms,
            fade_out_ms,
            block_out_from: None,
        }
    }

    #[test]
    fn open_fade_in_progresses_and_settles() {
        let mut clock = Clock::with_time(Duration::ZERO);
        let mut scrim = OutputScrim::new(clock.clone());
        let spec = sample_spec(true, 0.35, 160, 150);

        assert!(scrim.sync(Some(spec), None));
        assert!(scrim.are_animations_ongoing());
        assert_eq!(scrim.progress(), 0.0);

        clock.set_unadjusted(Duration::from_millis(80));
        let mid = scrim.progress();
        assert!(mid > 0.0 && mid < 1.0, "expected mid fade, got {mid}");

        clock.set_unadjusted(Duration::from_millis(160));
        assert_eq!(scrim.progress(), 1.0);
        scrim.advance_animations();
        assert!(!scrim.are_animations_ongoing());
        assert_eq!(scrim.spec, Some(spec));
    }

    #[test]
    fn close_fade_out_retains_spec_until_zero() {
        let mut clock = Clock::with_time(Duration::ZERO);
        let mut scrim = OutputScrim::new(clock.clone());
        let spec = sample_spec(true, 0.35, 160, 150);

        assert!(scrim.sync(Some(spec), None));
        clock.set_unadjusted(Duration::from_millis(200));
        scrim.advance_animations();
        assert_eq!(scrim.progress(), 1.0);

        assert!(scrim.sync(None, None));
        assert!(scrim.are_animations_ongoing());
        assert_eq!(scrim.spec, Some(spec));
        assert_eq!(scrim.progress(), 1.0);

        clock.set_unadjusted(Duration::from_millis(275));
        let mid = scrim.progress();
        assert!(mid > 0.0 && mid < 1.0, "expected mid fade-out, got {mid}");
        assert_eq!(scrim.spec, Some(spec));

        clock.set_unadjusted(Duration::from_millis(350));
        assert_eq!(scrim.progress(), 0.0);
        scrim.advance_animations();
        assert!(!scrim.are_animations_ongoing());
        assert_eq!(scrim.spec, None);
    }

    #[test]
    fn mid_fade_reversals_scale_duration_from_current_progress() {
        let mut clock = Clock::with_time(Duration::ZERO);
        let mut scrim = OutputScrim::new(clock.clone());
        let spec = sample_spec(true, 0.35, 200, 100);

        // Fade in to 40ms, then reverse to fade out.
        scrim.sync(Some(spec), None);
        clock.set_unadjusted(Duration::from_millis(40));
        let p_in = scrim.progress();
        assert!(p_in > 0.0 && p_in < 1.0);

        scrim.sync(None, None);
        let expected_out_ms = ((100.0 * f64::from(p_in)).round().max(1.0)) as u64;
        assert_eq!(
            scrim.anim.as_ref().unwrap().duration(),
            Duration::from_millis(expected_out_ms)
        );
        assert!((scrim.progress() - p_in).abs() < 1e-4);

        // Advance partway through fade-out, then reverse back to fade in.
        clock.set_unadjusted(Duration::from_millis(40 + expected_out_ms / 2));
        let p_out = scrim.progress();
        assert!(p_out > 0.0 && p_out < p_in);

        scrim.sync(Some(spec), None);
        let expected_in_ms = ((200.0 * (1.0 - f64::from(p_out))).round().max(1.0)) as u64;
        assert_eq!(
            scrim.anim.as_ref().unwrap().duration(),
            Duration::from_millis(expected_in_ms)
        );
        assert!((scrim.progress() - p_out).abs() < 1e-4);
    }

    #[test]
    fn live_slider_update_preserves_running_fade_in() {
        let mut clock = Clock::with_time(Duration::ZERO);
        let mut scrim = OutputScrim::new(clock.clone());
        let initial = sample_spec(true, 0.25, 160, 150);
        let updated = sample_spec(true, 0.60, 160, 150);

        assert!(scrim.sync(Some(initial), None));
        let orig_start = scrim.anim.as_ref().unwrap().start_time();
        let orig_dur = scrim.anim.as_ref().unwrap().duration();

        clock.set_unadjusted(Duration::from_millis(60));
        let before = scrim.progress();
        assert!(scrim.sync(Some(updated), None));
        assert_eq!(scrim.spec, Some(updated));
        assert_eq!(scrim.anim.as_ref().unwrap().start_time(), orig_start);
        assert_eq!(scrim.anim.as_ref().unwrap().duration(), orig_dur);
        assert_eq!(scrim.progress(), before);
    }

    #[test]
    fn live_toggle_off_retains_last_visible_spec_during_fade_out() {
        let mut clock = Clock::with_time(Duration::ZERO);
        let mut scrim = OutputScrim::new(clock.clone());
        let on = sample_spec(true, 0.35, 160, 150);
        let off = sample_spec(false, 0.0, 160, 120);

        scrim.sync(Some(on), None);
        clock.set_unadjusted(Duration::from_millis(160));
        scrim.advance_animations();
        assert_eq!(scrim.progress(), 1.0);

        assert!(scrim.sync(Some(off), None));
        assert_eq!(scrim.spec, Some(on));
        assert_eq!(
            scrim.anim.as_ref().unwrap().duration(),
            Duration::from_millis(120)
        );
        clock.set_unadjusted(Duration::from_millis(280));
        scrim.advance_animations();
        assert_eq!(scrim.spec, None);
    }

    #[test]
    fn complete_instantly_snaps_cleanly() {
        let mut clock = Clock::with_time(Duration::ZERO);
        clock.set_complete_instantly(true);
        let mut scrim = OutputScrim::new(clock);
        let spec = sample_spec(true, 0.35, 160, 150);

        scrim.sync(Some(spec), None);
        assert_eq!(scrim.progress(), 1.0);
        scrim.advance_animations();
        assert!(!scrim.are_animations_ongoing());

        scrim.sync(None, None);
        assert_eq!(scrim.progress(), 0.0);
        scrim.advance_animations();
        assert!(!scrim.are_animations_ongoing());
        assert_eq!(scrim.spec, None);
    }
}
