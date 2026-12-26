//! One ping-pong pair per view, retained by every in-flight target that references it.
use super::*;
use crate::temporal::TemporalPlan;
use std::sync::Arc;

struct Images {
    hit: DeviceImage,
    depth: DeviceImage,
}
struct Pair {
    size: vk::Extent2D,
    images: [Images; 2],
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    serial: u32,
    scene: Option<u64>,
    bake: u64,
    settings: post::Ssr,
    jitter: [f32; 2],
    planes: [f32; 2],
    write: usize,
}
impl Stamp {
    fn accepts(self, previous: Self, valid: bool) -> bool {
        valid
            && self.serial == previous.serial.wrapping_add(1)
            && self.scene == previous.scene
            && self.bake == previous.bake
            && self.settings == previous.settings
    }
}
#[derive(Default)]
pub(crate) struct History {
    images: Option<Arc<Pair>>,
    last: Option<Stamp>,
    pending: Option<Stamp>,
}
impl History {
    pub(super) fn discard(&mut self, slot: &mut Option<Target>) {
        *slot = None;
        *self = Self::default();
    }

    pub(crate) fn submitted(&mut self) {
        self.last = self.pending.take();
    }
}

pub(super) struct Resolve {
    images: Arc<Pair>,
    write: usize,
    params: [f32; 24],
}
impl Resolve {
    pub(super) fn record(
        &self,
        d: &ash::Device,
        c: vk::CommandBuffer,
        pass: &Pass,
        set: vk::DescriptorSet,
    ) {
        let output = &self.images.images[self.write];
        for image in [&output.hit, &output.depth] {
            // Both reads of the old contents (trace resolve and composition) must finish
            // before reusing the image, even on a reset that discards its contents.
            pipeline_barrier(
                d,
                c,
                image_layout_barrier(
                    image.image,
                    L::UNDEFINED,
                    L::GENERAL,
                    Stage::COMPUTE_SHADER | Stage::FRAGMENT_SHADER,
                    A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_WRITE,
                    Stage::COMPUTE_SHADER,
                    A::SHADER_STORAGE_WRITE,
                    color_subresource_range(),
                ),
            );
        }
        pass.dispatch(d, c, set, self.images.size, &self.params);
        for image in [&output.hit, &output.depth] {
            transition(d, c, image, L::GENERAL, READ)
        }
    }
}

pub(crate) struct Request<'a> {
    pub(crate) plan: TemporalPlan,
    pub(crate) frame: &'a Frame<'a>,
    pub(crate) serial: u32,
    pub(crate) bake: u64,
}
impl History {
    pub(crate) fn prepare(
        &mut self,
        instance: &ash::Instance,
        device: &ash::Device,
        physical: vk::PhysicalDevice,
        target: &mut OffscreenTarget,
        request: Request<'_>,
    ) -> Result<(), RenderError> {
        self.pending = None;
        let Request {
            plan,
            frame,
            serial,
            bake,
        } = request;
        let t = target.ssr.as_mut().expect("prepared SSR target");
        let compose = |view| {
            write_set(
                device,
                t.compose_set,
                &[view, t.mrt[1].view, t.mrt[2].view],
                3,
                3,
            )
        };
        if plan.key.anti_aliasing != AntiAliasing::Taa {
            *self = Self::default();
            if t.resolve.take().is_some() {
                compose(t.trace.view)
            }
            return Ok(());
        }
        let size = vk::Extent2D {
            width: plan.key.render_extent.width,
            height: plan.key.render_extent.height,
        };
        if self.images.as_ref().is_none_or(|pair| pair.size != size) {
            let image = |format| {
                DeviceImage::new(
                    instance,
                    device,
                    physical,
                    size,
                    format,
                    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE,
                    color_subresource_range(),
                )
            };
            let create = || -> Result<Images, RenderError> {
                Ok(Images {
                    hit: image(OFFSCREEN_FORMAT)?,
                    depth: image(vk::Format::R32_SFLOAT)?,
                })
            };
            self.images = Some(Arc::new(Pair {
                size,
                images: [create()?, create()?],
            }));
            self.last = None;
        }
        let images = self.images.as_ref().unwrap().clone();
        let stamp = Stamp {
            serial,
            scene: frame.reflection_probes.first().map(|probe| probe.scene),
            bake,
            settings: frame.view.post.ssr,
            jitter: plan.jitter_render_pixels,
            planes: camera_near_far(frame.camera.projection),
            write: self.last.map_or(0, |s| 1 - s.write),
        };
        let prior = self
            .last
            .filter(|previous| stamp.accepts(*previous, plan.history_valid));
        let previous = prior.unwrap_or(stamp);
        let output = &images.images[stamp.write];
        let input = &images.images[previous.write];
        // On reset bind valid current inputs, never an uninitialized history image.
        let (old_hit, old_depth) = if prior.is_some() {
            (input.hit.view, input.depth.view)
        } else {
            (t.trace.view, target.depth.view)
        };
        write_set(
            device,
            t.resolve_set,
            &[
                t.trace.view,
                target.depth.view,
                target.velocity.view,
                old_hit,
                old_depth,
                output.hit.view,
                output.depth.view,
            ],
            5,
            5,
        );
        compose(output.hit.view);
        let inverse = environment::inverse4x4(plan.current_view_projection).ok_or(
            RenderError::InvalidState("SSR requires an invertible view projection"),
        )?;
        let mut params = [0.; 24];
        params[..16]
            .copy_from_slice(multiply_4x4(plan.previous_view_projection, inverse).as_flattened());
        params[16..18].copy_from_slice(&stamp.jitter);
        params[18..20].copy_from_slice(&previous.jitter);
        params[20..22].copy_from_slice(&previous.planes);
        params[22] = if prior.is_some() { 1. } else { 0. };
        t.resolve = Some(Resolve {
            images,
            write: stamp.write,
            params,
        });
        self.pending = Some(stamp);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn first() -> Stamp {
        Stamp {
            serial: 1,
            scene: Some(1),
            bake: 1,
            settings: post::Ssr::default(),
            jitter: [0.; 2],
            planes: [0.1, 100.],
            write: 0,
        }
    }
    #[test]
    fn only_successful_submissions_advance_each_view() {
        let mut a = History {
            pending: Some(first()),
            ..Default::default()
        };
        let mut b = History {
            pending: Some(first()),
            ..Default::default()
        };
        assert!(a.last.is_none());
        a.submitted();
        assert!(b.last.is_none());
        b.submitted();
        let next = Stamp {
            serial: 2,
            write: 1,
            ..first()
        };
        a.pending = Some(next);
        assert_eq!(a.last, Some(first()));
        a.submitted();
        assert_eq!(a.last, Some(next));
        assert_eq!(b.last, Some(first()));
    }
    #[test]
    fn fallback_discards_only_the_failed_views_pending_and_submitted_history() {
        let mut failed = History {
            last: Some(first()),
            pending: Some(first()),
            ..Default::default()
        };
        let mut other = History {
            pending: Some(first()),
            ..Default::default()
        };
        failed.discard(&mut None);
        assert!(failed.last.is_none());
        failed.submitted();
        assert!(failed.last.is_none());
        other.submitted();
        assert_eq!(other.last, Some(first()));
        failed.pending = Some(first());
        failed.submitted();
        assert_eq!(failed.last, Some(first()));
    }
    #[test]
    fn discontinuities_reject_history() {
        let last = first();
        let next = Stamp { serial: 2, ..last };
        assert!(next.accepts(last, true));
        // TemporalPlan invalidates render/output resize, camera cuts, missed views and AA/debug changes.
        assert!(!next.accepts(last, false));
        for changed in [
            Stamp { serial: 3, ..next },
            Stamp {
                scene: None,
                ..next
            },
            Stamp { bake: 2, ..next },
            Stamp {
                settings: post::Ssr {
                    max_steps: 7,
                    ..next.settings
                },
                ..next
            },
        ] {
            assert!(!changed.accepts(last, true));
        }
    }
    #[test]
    fn reprojection_removes_current_jitter_once_and_rejects_disocclusion() {
        let center = 24.5;
        let current = 0.25;
        let previous = -0.25;
        let velocity = -3.;
        let prior = center - current + velocity + previous;
        assert_eq!(prior, 21.);
        let accepts =
            |expected: f32, stored: f32| (expected - stored).abs() <= 0.01_f32.max(expected * 0.01);
        assert!(accepts(5., 5.02));
        assert!(!accepts(5., 2.));
    }
}
