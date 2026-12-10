//! OSD lifecycle, Wayland event loop, layer-shell surface, timers, animation.
//!
//! The loop is synchronous and event-driven: `poll(2)` waits on the Wayland
//! socket, the IPC listener, and a single `timerfd`. There is no polling
//! interval and no background thread.

use std::collections::HashMap;
use std::io;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use cairo::ImageSurface;
use thiserror::Error;
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_region, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use log::{debug, info, warn};

use crate::animation::{Animation, FRAME_INTERVAL};
use crate::config::{AnimationKind, Config, Horizontal, Material, Monitor, Vertical};
use crate::icon_provider::IconProvider;
use crate::icons::SystemIconProvider;
use crate::ipc::Server;
use crate::renderer::content::Content;
use crate::renderer::{self, Rect, RenderError, Renderer};
use crate::wayland::{self as wl, BufferMapping};

const LAYER_NAMESPACE: &str = "osd";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
const CONTENT_COALESCE: Duration = Duration::from_millis(16);
const INITIAL_CONTENT_REVISION: u64 = 1;

/// Diagnostic switches, read once from the environment. Remove when done.
#[derive(Default)]
struct DebugFlags {
    /// OSD_DUMP=1: log corner alpha, panel/surface geometry, write frame PNGs.
    dump: bool,
    /// OSD_NO_EFFECT=1: never request ext_background_effect.
    no_effect: bool,
    /// OSD_NO_OPAQUE=1: never set the opaque region.
    no_opaque: bool,
    last_dump: Option<u64>,
}

impl DebugFlags {
    fn from_env() -> Self {
        let on = |k: &str| std::env::var(k).map(|v| v == "1").unwrap_or(false);
        Self {
            dump: on("OSD_DUMP"),
            no_effect: on("OSD_NO_EFFECT"),
            no_opaque: on("OSD_NO_OPAQUE"),
            last_dump: None,
        }
    }
}

/// OSD_NAMESPACE overrides the layer namespace, to test compositor layer rules.
fn layer_namespace() -> String {
    std::env::var("OSD_NAMESPACE").unwrap_or_else(|_| LAYER_NAMESPACE.to_owned())
}

/// Describes corner/center pixels of a premultiplied ARGB32 (little-endian) buffer.
fn probe_buffer(data: &[u8], stride: usize, w: usize, h: usize) -> String {
    let at = |name: &str, x: usize, y: usize| -> String {
        let i = y * stride + x * 4;
        match data.get(i..i + 4) {
            Some(p) => format!("{name}({x},{y}) a={:02x} rgb={:02x}{:02x}{:02x}", p[3], p[2], p[1], p[0]),
            None => format!("{name}({x},{y}) out-of-range"),
        }
    };
    [
        at("TL", 0, 0),
        at("TR", w.saturating_sub(1), 0),
        at("BL", 0, h.saturating_sub(1)),
        at("BR", w.saturating_sub(1), h.saturating_sub(1)),
        at("C", w / 2, h / 2),
    ]
    .join(" | ")
}

#[derive(Debug, Error)]
pub enum OsdError {
    #[error("cannot connect to Wayland: {0}")]
    Connect(String),
    #[error("Wayland protocol error: {0}")]
    Wayland(String),
    #[error("the compositor does not support the wlr-layer-shell protocol")]
    NoLayerShell,
    #[error("timed out waiting for the compositor to configure the layer surface")]
    ConfigureTimeout,
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

struct OutputInfo {
    proxy: wl_output::WlOutput,
    name: Option<String>,
    scale: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Waiting,
    Visible,
    Hiding,
    Done,
}

struct FrameCache {
    surface: ImageSurface,
    width: i32,
    height: i32,
    scale: u32,
    revision: u64,
}

impl FrameCache {
    /// Whether the cached frame is still valid for these parameters.
    ///
    /// A frame is invalidated by any change that can alter pixels: logical
    /// size, buffer scale, or content revision.
    fn matches(&self, width: i32, height: i32, scale: u32, revision: u64) -> bool {
        self.width == width
            && self.height == height
            && self.scale == scale
            && self.revision == revision
    }
}

/// Whether the compositor should blur the backdrop for this material.
fn wants_backdrop_blur(material: Material, compositor_supports_blur: bool) -> bool {
    matches!(material, Material::Blur | Material::Glass) && compositor_supports_blur
}

/// Horizontal spans approximating a rounded rectangle in surface-local
/// coordinates.
///
/// `wl_region` is rectangular, so compositor blur would leak into the panel's
/// corners unless the effect shape is described as a stack of one-pixel strips.
fn rounded_region_spans(panel: Rect, radius: f64) -> Vec<(i32, i32, i32, i32)> {
    if panel.w <= 0.0 || panel.h <= 0.0 {
        return Vec::new();
    }
    let radius = radius.max(0.0).min(panel.w / 2.0).min(panel.h / 2.0);
    let top = panel.y.round() as i32;
    let bottom = (panel.y + panel.h).round() as i32;
    let mut spans = Vec::new();

    for y in top..bottom {
        let relative = (f64::from(y) + 0.5) - panel.y;
        let inset = if relative < radius {
            let dy = radius - relative;
            radius - (radius * radius - dy * dy).max(0.0).sqrt()
        } else if relative > panel.h - radius {
            let dy = relative - (panel.h - radius);
            radius - (radius * radius - dy * dy).max(0.0).sqrt()
        } else {
            0.0
        };
        let left = (panel.x + inset).floor() as i32;
        let right = (panel.x + panel.w - inset).ceil() as i32;
        if right > left {
            spans.push((left, y, right - left, 1));
        }
    }

    spans
}

/// Advances the content revision only when visible content changed.
fn next_revision(current: u64, changed: bool) -> u64 {
    if changed {
        current.wrapping_add(1)
    } else {
        current
    }
}

/// Builds the icon provider, reporting discovery failures without hiding them.
///
/// The visual result is always the normal fallback chain; this only decides how
/// loudly the underlying diagnostic is surfaced.
fn icon_provider_for(content: &Content, config: &Config) -> SystemIconProvider {
    match SystemIconProvider::from_config(config) {
        Ok(icons) => icons,
        Err(error) => {
            if content.as_keyboard().is_some() || content.as_level().is_some() {
                warn!("dynamic icons unavailable: {error}; using configured/built-in icon");
            } else {
                debug!("dynamic icons unavailable: {error}");
            }
            SystemIconProvider::disabled()
        }
    }
}

/// Builds and stores a frame when the cache does not already match.
///
/// Kept as a free function so the cache rule can be tested without a Wayland
/// connection. The icon provider lives outside the frame cache: rebuilding a
/// frame never discards rasterized icons.
#[allow(clippy::too_many_arguments)]
fn ensure_cached_frame(
    cache: &mut Option<FrameCache>,
    renderer: &mut Renderer,
    content: &Content,
    width: i32,
    height: i32,
    scale: u32,
    revision: u64,
    icons: &mut dyn IconProvider,
) -> Result<(), RenderError> {
    let needs_rebuild = match cache {
        Some(cached) => !cached.matches(width, height, scale, revision),
        None => true,
    };
    if needs_rebuild {
        let surface = renderer.build_frame_with_icons(content, width, height, scale, icons)?;

        #[cfg(debug_assertions)]
        {
            surface.flush();
            let _ = surface.write_to_png(&mut std::fs::File::create("/tmp/osd-frame.png").unwrap());
        }

        *cache = Some(FrameCache {
            surface,
            width,
            height,
            scale,
            revision,
        });
    }
    Ok(())
}

struct BufferEntry {
    buffer: wl_buffer::WlBuffer,
    mapping: BufferMapping,
    width: i32,
    height: i32,
}

struct FreeBuffer {
    buffer: wl_buffer::WlBuffer,
    mapping: BufferMapping,
    id: u64,
    width: i32,
    height: i32,
}

pub struct Osd {
    config: Config,
    renderer: Renderer,
    content: Content,
    content_revision: u64,
    icons: SystemIconProvider,

    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
    qh: QueueHandle<Self>,

    surface: Option<wl_surface::WlSurface>,
    layer: Option<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1>,
    background_effect: Option<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1>,
    background_effect_surface:
        Option<ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1>,
    background_blur_supported: bool,
    configured: bool,
    surface_size: (i32, i32),
    requested_size: (i32, i32),
    scale: i32,
    scale_dirty: bool,
    preferred_scale: Option<i32>,

    outputs: Vec<OutputInfo>,
    chosen_output: Option<wl_output::WlOutput>,
    chosen_output_index: Option<usize>,
    entered_output: Option<usize>,

    phase: Phase,
    animation: Option<Animation>,
    next_frame_at: Option<Instant>,
    expiry: Option<Instant>,
    startup_deadline: Instant,
    pending_render_at: Option<Instant>,
    last_content_render: Option<Instant>,

    frame: Option<FrameCache>,
    buffers: HashMap<u64, BufferEntry>,
    free_buffers: Vec<FreeBuffer>,
    next_buffer_id: u64,

    timer_fd: std::os::fd::OwnedFd,
    repaint_needed: bool,
    exit: bool,
    exit_immediately: bool,
    started: Instant,
    debug: DebugFlags,
}

impl Osd {
    /// Surface size for the current content: the keyboard strip geometry or the
    /// square level panel, chosen by content kind.
    fn size_for(config: &Config, content: &Content) -> (i32, i32) {
        content.surface_size(config)
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        content: Content,
        config: Config,
        qh: QueueHandle<Self>,
        compositor: wl_compositor::WlCompositor,
        shm: wl_shm::WlShm,
        layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
        background_effect: Option<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1>,
        outputs: Vec<OutputInfo>,
        started: Instant,
    ) -> Result<Self, OsdError> {
        let requested_size = Self::size_for(&config, &content);
        let icons = icon_provider_for(&content, &config);
        Ok(Self {
            renderer: Renderer::new(config.clone()),
            content,
            content_revision: INITIAL_CONTENT_REVISION,
            icons,
            config,
            compositor,
            shm,
            layer_shell,
            qh,
            surface: None,
            layer: None,
            background_effect,
            background_effect_surface: None,
            background_blur_supported: false,
            configured: false,
            surface_size: requested_size,
            requested_size,
            scale: 1,
            scale_dirty: false,
            preferred_scale: None,
            outputs,
            chosen_output: None,
            chosen_output_index: None,
            entered_output: None,
            phase: Phase::Waiting,
            animation: None,
            next_frame_at: None,
            expiry: None,
            startup_deadline: Instant::now() + STARTUP_TIMEOUT,
            pending_render_at: None,
            last_content_render: None,
            frame: None,
            buffers: HashMap::new(),
            free_buffers: Vec::new(),
            next_buffer_id: 1,
            timer_fd: wl::create_timerfd()?,
            repaint_needed: false,
            exit: false,
            exit_immediately: false,
            started,
            debug: DebugFlags::from_env(),
        })
    }

    fn select_output(&mut self) -> Result<(), OsdError> {
        match &self.config.position.monitor {
            Monitor::Focused => {
                debug!("using focused monitor");
            }
            Monitor::Named(name) => {
                let found = self
                    .outputs
                    .iter()
                    .position(|output| output.name.as_deref() == Some(name.as_str()));
                match found {
                    Some(index) => {
                        self.chosen_output_index = Some(index);
                        self.chosen_output = Some(self.outputs[index].proxy.clone());
                        self.scale = self.outputs[index].scale.max(1);
                        debug!("using monitor `{}` (scale {})", name, self.scale);
                    }
                    None => {
                        warn!("monitor `{name}` not found; using the focused output");
                    }
                }
            }
        }
        Ok(())
    }

    fn create_surface(&mut self) -> Result<(), OsdError> {
        let surface = self.compositor.create_surface(&self.qh, ());
        if self.scale > 1 && surface.version() >= 3 {
            surface.set_buffer_scale(self.scale);
        }
        
        // Never accept pointer input: the OSD is purely informational.
        let empty_region = self.compositor.create_region(&self.qh, ());
        surface.set_input_region(Some(&empty_region));
        empty_region.destroy();

        // Tell the compositor which parts of the surface are opaque for proper
        // compositing. For solid materials this is the entire panel; for
        // translucent materials we set no opaque region (fully transparent).
        if self.config.material == Material::Solid  && !self.debug.no_opaque {
            let opaque_region = self.compositor.create_region(&self.qh, ());
            let panel = renderer::compute_panel_rect(
                self.requested_size.0,
                self.requested_size.1,
                renderer::UiScale::new(1.0),
                self.config.colors.shadow.is_some(),
            );
            if self.debug.dump {
                let p = renderer::compute_panel_rect(
                    self.requested_size.0, self.requested_size.1,
                    renderer::UiScale::new(1.0), self.config.colors.shadow.is_some(),
                );
                info!(
                    "DBG surface={}x{} panel=({:.1},{:.1} {:.1}x{:.1}) shadow_some={} material={:?} blur_supported={}",
                    self.requested_size.0, self.requested_size.1, p.x, p.y, p.w, p.h,
                    self.config.colors.shadow.is_some(), self.config.material,
                    self.background_blur_supported,
                );
            }
            let radius = if self.content.as_level().is_some() {
                f64::from(self.config.level.radius)
            } else {
                f64::from(self.config.geometry.radius)
            };
            for (x, y, w, h) in rounded_region_spans(panel, radius) {
                opaque_region.add(x, y, w, h);
            }
            surface.set_opaque_region(Some(&opaque_region));
            opaque_region.destroy();
        }

        let layer = self.layer_shell.get_layer_surface(
            &surface,
            self.chosen_output.as_ref(),
            zwlr_layer_shell_v1::Layer::Overlay,
            layer_namespace(),
            &self.qh,
            (),
        );
        layer.set_size(
            self.requested_size.0.max(1) as u32,
            self.requested_size.1.max(1) as u32,
        );
        layer.set_anchor(self.anchors());
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        let (top, right, bottom, left) = self.margins(1.0);
        layer.set_margin(top, right, bottom, left);
        debug!(
            "layer anchors {:?}, margins top={top} right={right} bottom={bottom} left={left}",
            self.anchors()
        );

        info!(
            "blur: material={:?} manager_present={} capability_blur={}",
            self.config.material,
            self.background_effect.is_some(),
            self.background_blur_supported
        );
        // Request real backdrop blur when the compositor advertises it. The
        // renderer still applies a translucent tint so the material remains
        // legible on compositors without this staging protocol.
        if !self.debug.no_effect
            && wants_backdrop_blur(self.config.material, self.background_blur_supported) {
            if let Some(manager) = &self.background_effect {
                let effect = manager.get_background_effect(&surface, &self.qh, ());
                let region = self.compositor.create_region(&self.qh, ());
                let panel = renderer::compute_panel_rect(
                    self.requested_size.0,
                    self.requested_size.1,
                    renderer::UiScale::new(1.0),
                    self.config.colors.shadow.is_some(),
                );
                let radius = if self.content.as_level().is_some() {
                    f64::from(self.config.level.radius)
                } else {
                    f64::from(self.config.geometry.radius)
                };
                match std::env::var("OSD_BLUR_REGION").as_deref() {
                    Ok("full") => region.add(0, 0, self.requested_size.0, self.requested_size.1),
                    Ok("rect") => region.add(
                        panel.x.floor() as i32,
                        panel.y.floor() as i32,
                        panel.w.ceil() as i32,
                        panel.h.ceil() as i32,
                    ),
                    _ => {
                        for (x, y, w, h) in rounded_region_spans(panel, radius) {
                            region.add(x, y, w, h);
                        }
                    }
                }
                info!("blur: set_blur_region sent, panel={:?}", (panel.x, panel.y, panel.w, panel.h));
                effect.set_blur_region(Some(&region));
                region.destroy();
                self.background_effect_surface = Some(effect);
            }
        }

        self.surface = Some(surface);
        self.layer = Some(layer);
        self.commit();
        debug!("layer surface requested after {:?}", self.started.elapsed());
        Ok(())
    }

    /// Resize the layer surface to the current `requested_size` (used when the
    /// content kind changes the required panel shape) and commit. The compositor
    /// answers with a configure that re-enables rendering.
    fn reconfigure_requested_size(&mut self) -> Result<(), OsdError> {
        if let Some(layer) = &self.layer {
            layer.set_size(
                self.requested_size.0.max(1) as u32,
                self.requested_size.1.max(1) as u32,
            );
        }
        self.commit();
        Ok(())
    }

    fn anchors(&self) -> zwlr_layer_surface_v1::Anchor {
        let mut anchors = zwlr_layer_surface_v1::Anchor::empty();
        match self.config.position.horizontal {
            Horizontal::Left => anchors |= zwlr_layer_surface_v1::Anchor::Left,
            Horizontal::Center => {}
            Horizontal::Right => anchors |= zwlr_layer_surface_v1::Anchor::Right,
        }
        match self.config.position.vertical {
            Vertical::Top => anchors |= zwlr_layer_surface_v1::Anchor::Top,
            Vertical::Center => {}
            Vertical::Bottom => anchors |= zwlr_layer_surface_v1::Anchor::Bottom,
        }
        anchors
    }

    fn slide_travel(&self) -> i32 {
        if self.config.animation.kind != AnimationKind::Slide
            || self.config.position.vertical == Vertical::Center
        {
            return 0;
        }
        let y = self.config.position.y.max(0);
        (self.surface_size.1 / 2).min(24).min(y).max(0)
    }

    /// Margins for a slide progress value (1.0 = resting position).
    fn margins(&self, value: f32) -> (i32, i32, i32, i32) {
        let (mut top, mut right, mut bottom, mut left) = (0, 0, 0, 0);
        let offset = (((1.0 - value.clamp(0.0, 1.0)) * self.slide_travel() as f32).round()) as i32;
        match self.config.position.vertical {
            Vertical::Top => top = (self.config.position.y - offset).max(0),
            Vertical::Center => {}
            Vertical::Bottom => bottom = (self.config.position.y - offset).max(0),
        }
        match self.config.position.horizontal {
            Horizontal::Left => left = self.config.position.x,
            Horizontal::Center => {}
            Horizontal::Right => right = self.config.position.x,
        }
        (top, right, bottom, left)
    }

    fn apply_slide(&self, value: f32) {
        if let Some(layer) = &self.layer {
            let (top, right, bottom, left) = self.margins(value);
            layer.set_margin(top, right, bottom, left);
        }
    }

    fn effective_animation(&self) -> AnimationKind {
        if self.config.animation.duration_ms == 0 {
            return AnimationKind::None;
        }
        match self.config.animation.kind {
            // Sliding is meaningless when the OSD is vertically centered or
            // has no travel distance; fall back to a fade instead of drawing
            // identical frames.
            AnimationKind::Slide if self.slide_travel() == 0 => AnimationKind::Fade,
            other => other,
        }
    }

    fn animation_duration(&self) -> Duration {
        Duration::from_millis(self.config.animation.duration_ms)
    }

    fn commit(&self) {
        if let Some(surface) = &self.surface {
            surface.commit();
        }
    }

    fn effective_scale(&self) -> i32 {
        self.preferred_scale
            .or_else(|| {
                self.entered_output
                    .and_then(|i| self.outputs.get(i).map(|o| o.scale))
            })
            .or_else(|| {
                self.chosen_output_index
                    .and_then(|i| self.outputs.get(i).map(|o| o.scale))
            })
            .unwrap_or(1)
            .clamp(1, 8)
    }

    fn current_value(&self, now: Instant) -> f32 {
        self.animation.as_ref().map(|a| a.value(now)).unwrap_or(1.0)
    }

    fn start_show(&mut self, now: Instant) -> Result<(), OsdError> {
        if !self.configured || self.exit {
            return Ok(());
        }
        let kind = self.effective_animation();
        let from = if self.phase == Phase::Hiding {
            self.animation.as_ref().map(|a| a.value(now)).unwrap_or(0.0)
        } else if self.phase == Phase::Visible {
            self.current_value(now)
        } else {
            0.0
        };

        self.phase = Phase::Visible;
        self.expiry = Some(now + Duration::from_millis(self.config.timer.duration_ms.max(1)));

        if kind == AnimationKind::Slide {
            self.apply_slide(from);
        }
        let alpha = if kind == AnimationKind::Fade {
            from
        } else {
            1.0
        };
        self.animation = None;
        self.next_frame_at = None;
        self.render_content_with_alpha(now, alpha)?;

        if kind != AnimationKind::None && from < 0.999 {
            let remaining = (1.0 - from).clamp(0.02, 1.0);
            let duration = self.animation_duration().mul_f32(remaining);
            if !duration.is_zero() {
                self.animation = Some(Animation::new(kind, from, 1.0, now, duration));
                self.next_frame_at = Some(now + FRAME_INTERVAL.min(duration));
            } else if kind == AnimationKind::Slide {
                self.apply_slide(1.0);
                self.commit();
            }
        }
        info!(
            "showing OSD {:?} at {}x{} scale {} ({:?})",
            self.phase, self.surface_size.0, self.surface_size.1, self.scale, kind
        );
        Ok(())
    }

    fn start_hide(&mut self, now: Instant) -> Result<(), OsdError> {
        if self.phase != Phase::Visible {
            return Ok(());
        }
        let kind = self.effective_animation();
        if kind == AnimationKind::None {
            self.teardown();
            return Ok(());
        }
        let from = self
            .animation
            .as_ref()
            .map(|a| a.value(now))
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let duration = self.animation_duration().mul_f32(from.max(0.02));
        if duration.is_zero() {
            self.teardown();
            return Ok(());
        }
        self.phase = Phase::Hiding;
        self.pending_render_at = None;
        self.animation = Some(Animation::new(kind, from, 0.0, now, duration));
        self.next_frame_at = Some(now + FRAME_INTERVAL.min(duration));
        Ok(())
    }

    fn update(&mut self, content: Content, now: Instant) -> Result<(), OsdError> {
        let changed = content != self.content;
        if changed {
            let new_size = Self::size_for(&self.config, &content);
            let resized = new_size != self.requested_size;
            self.content = content;
            self.content_revision = next_revision(self.content_revision, changed);
            self.frame = None;
            if resized {
                // The new content needs a different surface shape (keyboard
                // strip <-> level square). Reconfigure before repainting.
                self.requested_size = new_size;
                self.surface_size = new_size;
                self.configured = false;
                if self.layer.is_some() {
                    self.reconfigure_requested_size()?;
                }
            }
        }
        self.expiry = Some(now + Duration::from_millis(self.config.timer.duration_ms.max(1)));

        if !self.configured || self.exit || self.phase == Phase::Waiting {
            return Ok(());
        }

        if self.phase == Phase::Hiding {
            self.start_show(now)?;
            return Ok(());
        }
        if changed {
            if self.animation.is_some() {
                self.pending_render_at = None;
                self.render_content(now)?;
            } else if self
                .last_content_render
                .is_some_and(|last| now.saturating_duration_since(last) < CONTENT_COALESCE)
            {
                self.pending_render_at = Some(self.last_content_render.unwrap() + CONTENT_COALESCE);
            } else {
                self.pending_render_at = None;
                self.render_content(now)?;
            }
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<(), OsdError> {
        let now = Instant::now();
        if self.exit {
            return Ok(());
        }
        if !self.configured {
            if now >= self.startup_deadline {
                return Err(OsdError::ConfigureTimeout);
            }
            self.arm_timer()?;
            return Ok(());
        }
        if self.scale_dirty {
            self.apply_scale(now)?;
        }
        if self.repaint_needed && self.phase == Phase::Visible {
            self.repaint_needed = false;
            self.render_content(now)?;
        }
        if self.phase == Phase::Waiting {
            self.start_show(now)?;
        }
        if let Some(due) = self.pending_render_at {
            if now >= due {
                self.pending_render_at = None;
                self.render_content(now)?;
            }
        }

        if let Some(animation) = self.animation {
            let kind = animation.kind();
            let frame_due = self.next_frame_at.is_some_and(|t| now >= t);
            if animation.is_done(now) {
                if self.phase == Phase::Hiding {
                    self.teardown();
                    return Ok(());
                }
                if kind == AnimationKind::Fade {
                    self.paint(1.0, now)?;
                } else if kind == AnimationKind::Slide {
                    self.apply_slide(1.0);
                    self.commit();
                }
                self.animation = None;
                self.next_frame_at = None;
            } else if frame_due {
                let value = animation.value(now);
                if kind == AnimationKind::Fade {
                    self.paint(value, now)?;
                } else if kind == AnimationKind::Slide {
                    self.apply_slide(value);
                    self.commit();
                }
                self.next_frame_at = Some(now + animation.next_frame_in(now));
            }
        }

        if self.phase == Phase::Visible {
            if let Some(expiry) = self.expiry {
                if now >= expiry {
                    self.start_hide(now)?;
                }
            }
        }
        self.arm_timer()?;
        Ok(())
    }

    fn apply_scale(&mut self, now: Instant) -> Result<(), OsdError> {
        let scale = self.effective_scale();
        self.scale_dirty = false;
        if scale == self.scale {
            return Ok(());
        }
        self.scale = scale;
        self.frame = None;
        if let Some(surface) = &self.surface {
            if surface.version() >= 3 {
                surface.set_buffer_scale(scale);
            }
        }
        debug!("buffer scale changed to {scale}");
        if self.phase == Phase::Visible {
            self.render_content(now)?;
        }
        Ok(())
    }

    fn render_content(&mut self, now: Instant) -> Result<(), OsdError> {
        let value = self.current_value(now);
        let kind = self
            .animation
            .map(|a| a.kind())
            .unwrap_or_else(|| self.effective_animation());
        if kind == AnimationKind::Slide {
            self.apply_slide(value);
        }
        let alpha = if kind == AnimationKind::Fade {
            value
        } else {
            1.0
        };
        self.render_content_with_alpha(now, alpha)
    }

    fn render_content_with_alpha(&mut self, now: Instant, alpha: f32) -> Result<(), OsdError> {
        if !self.configured || self.phase == Phase::Done {
            return Ok(());
        }
        self.paint(alpha, now)?;
        self.last_content_render = Some(now);
        Ok(())
    }

    fn ensure_frame(&mut self) -> Result<(), OsdError> {
        let (width, height) = self.surface_size;
        let scale = self.scale.max(1) as u32;
        let revision = self.content_revision;
        ensure_cached_frame(
            &mut self.frame,
            &mut self.renderer,
            &self.content,
            width,
            height,
            scale,
            revision,
            &mut self.icons,
        )?;
        if self.debug.dump && self.debug.last_dump != Some(self.content_revision) {
            if let Some(f) = &self.frame {
                f.surface.flush();
                let path = format!("/tmp/osd-frame-r{}.png", self.content_revision);
                if let Ok(mut file) = std::fs::File::create(&path) {
                    let _ = f.surface.write_to_png(&mut file);
                    info!("DBG wrote {path}");
                }
            }
            self.debug.last_dump = Some(self.content_revision);
        }
        Ok(())
    }

    fn paint(&mut self, alpha: f32, now: Instant) -> Result<(), OsdError> {
        let Some(surface) = self.surface.clone() else {
            return Ok(());
        };
        if !self.configured {
            return Ok(());
        }
        self.ensure_frame()?;
        let (logical_w, logical_h) = self.surface_size;
        let scale = self.scale.max(1);
        let device_w = logical_w.saturating_mul(scale);
        let device_h = logical_h.saturating_mul(scale);
        let stride = device_w.saturating_mul(4);
        let Some(frame) = &self.frame else {
            return Ok(());
        };

        // Reuse a released buffer of the same size when possible; otherwise
        // allocate a new memfd-backed one. A small pool keeps steady-state
        // animation memory flat and avoids per-frame allocations.
        let reused = self
            .free_buffers
            .iter()
            .position(|candidate| candidate.width == device_w && candidate.height == device_h);
        let (id, buffer, mut mapping) = match reused {
            Some(index) => {
                let free = self.free_buffers.swap_remove(index);
                (free.id, free.buffer, free.mapping)
            }
            None => {
                let id = self.next_buffer_id;
                self.next_buffer_id = self.next_buffer_id.wrapping_add(1);
                let (buffer, mapping) =
                    wl::create_shm_buffer(&self.shm, &self.qh, device_w, device_h, id)?;
                (id, buffer, mapping)
            }
        };
        renderer::composite(&frame.surface, mapping.data_mut(), stride, f64::from(alpha))?;
        if self.debug.dump {
            info!(
                "DBG buffer {}x{} alpha={:.2}: {}",
                device_w, device_h, alpha,
                probe_buffer(&*mapping.data_mut(), stride as usize, device_w as usize, device_h as usize)
            );
        }
        if self.last_content_render.is_none() {
            debug!("first frame submitted after {:?}", self.started.elapsed());
        }

        if surface.version() >= 3 {
            surface.set_buffer_scale(scale);
        }
        surface.attach(Some(&buffer), 0, 0);
        if surface.version() >= 4 {
            surface.damage_buffer(0, 0, device_w, device_h);
        } else {
            surface.damage(0, 0, logical_w, logical_h);
        }
        surface.commit();

        self.buffers.insert(
            id,
            BufferEntry {
                buffer,
                mapping,
                width: device_w,
                height: device_h,
            },
        );
        self.last_content_render = Some(now);
        Ok(())
    }

    fn teardown(&mut self) {
        if self.phase == Phase::Done {
            return;
        }
        self.phase = Phase::Done;
        self.animation = None;
        self.next_frame_at = None;
        self.expiry = None;
        self.pending_render_at = None;
        self.destroy_surface();
        self.exit = true;
    }

    fn destroy_surface(&mut self) {
        if let Some(effect) = self.background_effect_surface.take() {
            effect.destroy();
        }
        if let Some(surface) = &self.surface {
            surface.attach(None, 0, 0);
            surface.commit();
        }
        if let Some(layer) = self.layer.take() {
            layer.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        if let Some(manager) = self.background_effect.take() {
            manager.destroy();
        }
        // Drop buffer proxies without sending `destroy`: some may still be
        // attached to the compositor until the connection closes moments
        // later. The compositor reclaims them with the connection; unmapping
        // the shm memory here is safe because the process is exiting.
        self.buffers.clear();
        self.free_buffers.clear();
        self.frame = None;
    }

    fn arm_timer(&self) -> Result<(), OsdError> {
        let mut deadline: Option<Instant> = None;
        let mut consider = |candidate: Option<Instant>| {
            if let Some(candidate) = candidate {
                deadline = Some(match deadline {
                    Some(current) => current.min(candidate),
                    None => candidate,
                });
            }
        };
        if !self.configured {
            consider(Some(self.startup_deadline));
        }
        if self.phase == Phase::Visible && !self.exit_immediately {
            consider(self.pending_render_at);
            consider(self.expiry);
        }
        consider(self.next_frame_at);
        wl::arm_timer(&self.timer_fd, deadline)?;
        Ok(())
    }

    fn handle_configure(&mut self, serial: u32, width: u32, height: u32) {
        if let Some(layer) = &self.layer {
            layer.ack_configure(serial);
        }
        let new_width = if width > 0 {
            width as i32
        } else {
            self.requested_size.0
        };
        let new_height = if height > 0 {
            height as i32
        } else {
            self.requested_size.1
        };
        if !self.configured || new_width != self.surface_size.0 || new_height != self.surface_size.1
        {
            self.surface_size = (new_width, new_height);
            self.frame = None;
            self.repaint_needed = self.phase == Phase::Visible;
            debug!("configured layer surface at {new_width}x{new_height}");
        }
        self.configured = true;
        debug!("configured after {:?}", self.started.elapsed());
        debug!("configure serial={serial} got={width}x{height} requested={:?}", self.requested_size);
    }

    fn handle_surface_event(&mut self, event: wl_surface::Event) {
        match event {
            wl_surface::Event::Enter { output } => {
                if let Some(index) = self
                    .outputs
                    .iter()
                    .position(|candidate| candidate.proxy.id() == output.id())
                {
                    self.entered_output = Some(index);
                    self.scale_dirty = true;
                }
            }
            wl_surface::Event::Leave { output } => {
                if let Some(index) = self.entered_output {
                    if self
                        .outputs
                        .get(index)
                        .is_some_and(|o| o.proxy.id() == output.id())
                    {
                        self.entered_output = None;
                    }
                }
            }
            wl_surface::Event::PreferredBufferScale { factor } => {
                self.preferred_scale = Some(factor.clamp(1, 8));
                self.scale_dirty = true;
            }
            _ => {}
        }
    }
}

delegate_noop!(Osd: ignore wl_compositor::WlCompositor);
delegate_noop!(Osd: ignore wl_shm::WlShm);
delegate_noop!(Osd: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Osd: ignore wl_region::WlRegion);
delegate_noop!(Osd: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
delegate_noop!(Osd: ignore ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1);

impl Dispatch<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, ()> for Osd {
    fn event(
        state: &mut Self,
        _manager: &ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities {
            flags: wayland_client::WEnum::Value(flags),
        } = event
        {
            state.background_blur_supported =
                flags.contains(ext_background_effect_manager_v1::Capability::Blur);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Osd {
    fn event(
        _state: &mut Self,
        _registry: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // Output hotplug is irrelevant for an overlay that lives for ~1.5s.
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for Osd {
    fn event(
        state: &mut Self,
        _surface: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        state.handle_surface_event(event);
    }
}

impl Dispatch<wl_output::WlOutput, usize> for Osd {
    fn event(
        state: &mut Self,
        _output: &wl_output::WlOutput,
        event: wl_output::Event,
        index: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(info) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => info.name = Some(name),
            wl_output::Event::Scale { factor } => {
                info.scale = factor.max(1);
                if state.entered_output == Some(*index) || state.chosen_output_index == Some(*index)
                {
                    state.scale_dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for Osd {
    fn event(
        state: &mut Self,
        _layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => state.handle_configure(serial, width, height),
            zwlr_layer_surface_v1::Event::Closed => {
                info!("compositor closed the layer surface");
                state.exit = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, u64> for Osd {
    fn event(
        state: &mut Self,
        _buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        id: &u64,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(entry) = state.buffers.remove(id) {
                if state.free_buffers.len() < 4 {
                    state.free_buffers.push(FreeBuffer {
                        buffer: entry.buffer,
                        mapping: entry.mapping,
                        id: *id,
                        width: entry.width,
                        height: entry.height,
                    });
                } else {
                    entry.buffer.destroy();
                }
            }
        }
    }
}

/// Connect, create the overlay, and run until the notification has expired.
pub fn run(content: Content, config: Config, server: Server) -> Result<(), OsdError> {
    let started = Instant::now();
    debug!("connecting to Wayland");
    let conn = Connection::connect_to_env().map_err(|err| OsdError::Connect(err.to_string()))?;
    info!("connected to Wayland after {:?}", started.elapsed());
    let (globals, mut queue) = wayland_client::globals::registry_queue_init::<Osd>(&conn)
        .map_err(|err| OsdError::Wayland(err.to_string()))?;
    let qh = queue.handle();

    let compositor = globals
        .bind::<wl_compositor::WlCompositor, _, _>(&qh, 1..=6, ())
        .map_err(|err| OsdError::Wayland(format!("wl_compositor: {err}")))?;
    let shm = globals
        .bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ())
        .map_err(|err| OsdError::Wayland(format!("wl_shm: {err}")))?;
    let layer_shell = globals
        .bind::<zwlr_layer_shell_v1::ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
        .map_err(|_| OsdError::NoLayerShell)?;
    // Optional staging protocol: unavailable compositors fall back to the
    // renderer's frosted tint for the `blur` material.
    let background_effect = globals
        .bind::<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, _, _>(
            &qh,
            1..=1,
            (),
        )
        .ok();

    let mut outputs = Vec::new();
    let registry = globals.registry();
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            let index = outputs.len();
            let proxy = registry.bind::<wl_output::WlOutput, _, _>(
                global.name,
                global.version.min(4),
                &qh,
                index,
            );
            outputs.push(OutputInfo {
                proxy,
                name: None,
                scale: 1,
            });
        }
    }

    let mut osd = Osd::new(
        content,
        config,
        qh,
        compositor,
        shm,
        layer_shell,
        background_effect,
        outputs,
        started,
    )?;
    queue
        .roundtrip(&mut osd)
        .map_err(|err| OsdError::Wayland(err.to_string()))?;
    osd.select_output()?;
    osd.create_surface()?;

    let wayland_fd = conn.prepare_read().map(|guard| {
        let fd = guard.connection_fd().as_raw_fd();
        drop(guard);
        fd
    });

    let result = event_loop(&conn, &mut queue, &mut osd, &server, wayland_fd);
    osd.destroy_surface();
    // Flush the surface destruction requests best-effort.
    let _ = conn.flush();
    result
}

fn event_loop(
    conn: &Connection,
    queue: &mut EventQueue<Osd>,
    osd: &mut Osd,
    server: &Server,
    _initial_fd: Option<i32>,
) -> Result<(), OsdError> {
    loop {
        if osd.exit {
            return Ok(());
        }
        queue
            .dispatch_pending(osd)
            .map_err(|err| OsdError::Wayland(err.to_string()))?;
        osd.tick()?;
        conn.flush()
            .map_err(|err| OsdError::Wayland(err.to_string()))?;
        if osd.exit {
            return Ok(());
        }

        let guard = queue.prepare_read();
        let wayland_fd = guard
            .as_ref()
            .map(|guard| guard.connection_fd().as_raw_fd())
            .unwrap_or(-1);
        let mut fds = [
            libc::pollfd {
                fd: wayland_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: server.listener().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: osd.timer_fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // If events are already queued, still check IPC/timer without blocking.
        let timeout = if guard.is_some() { -1 } else { 0 };
        // SAFETY: fds points to three initialized pollfd structs.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(OsdError::Io(err));
        }

        if fds[0].revents & libc::POLLIN != 0 {
            if let Some(guard) = guard {
                match guard.read() {
                    Ok(_) => {}
                    Err(err) => match &err {
                        wayland_client::backend::WaylandError::Io(io_err)
                            if io_err.kind() == io::ErrorKind::WouldBlock => {}
                        _ => {
                            return Err(OsdError::Wayland(err.to_string()));
                        }
                    },
                }
            }
        }
        if fds[1].revents & libc::POLLIN != 0 {
            let updates = server.accept_updates(4);
            if let Some(content) = updates.into_iter().last() {
                let now = Instant::now();
                osd.update(content, now)?;
                info!("received IPC update");
            }
        }
        if fds[2].revents & libc::POLLIN != 0 {
            wl::drain_timer(&osd.timer_fd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_config() -> Config {
        Config::default()
    }

    #[test]
    fn blur_region_spans_follow_the_rounded_panel() {
        let panel = Rect {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 60.0,
        };
        let spans = rounded_region_spans(panel, 12.0);
        assert!(!spans.is_empty());

        let top = spans.first().unwrap();
        let middle = spans[spans.len() / 2];
        assert!(top.0 > middle.0, "top corner must be inset");
        assert!(
            top.0 + top.2 < middle.0 + middle.2,
            "top corner must be narrower"
        );

        for (x, y, w, h) in spans {
            assert!(x >= 10 && y >= 20);
            assert!(x + w <= 110, "span {x}+{w} escapes the panel");
            assert!(y + h <= 80);
            assert!(w > 0 && h > 0);
        }
    }

    #[test]
    fn blur_and_glass_request_backdrop_blur_when_capable() {
        assert!(wants_backdrop_blur(Material::Blur, true));
        assert!(wants_backdrop_blur(Material::Glass, true));
        assert!(!wants_backdrop_blur(Material::Blur, false));
        assert!(!wants_backdrop_blur(Material::Glass, false));
        for material in [Material::Solid, Material::Transparent] {
            assert!(!wants_backdrop_blur(material, true));
        }
    }

    #[test]
    fn anchors_follow_position() {
        let mut config = default_config();
        config.position.horizontal = Horizontal::Left;
        config.position.vertical = Vertical::Bottom;
        // Construction is done through a helper-free fake: we only need the
        // pure anchor computation, duplicated here via the same match.
        let mut anchors = zwlr_layer_surface_v1::Anchor::empty();
        if config.position.horizontal == Horizontal::Left {
            anchors |= zwlr_layer_surface_v1::Anchor::Left;
        }
        if config.position.vertical == Vertical::Bottom {
            anchors |= zwlr_layer_surface_v1::Anchor::Bottom;
        }
        assert!(anchors.contains(zwlr_layer_surface_v1::Anchor::Left));
        assert!(anchors.contains(zwlr_layer_surface_v1::Anchor::Bottom));
        assert!(!anchors.contains(zwlr_layer_surface_v1::Anchor::Top));
    }

    #[test]
    fn size_for_matches_content_kind() {
        let config = default_config();
        // Keyboard uses the strip geometry.
        let kb = Content::Keyboard(
            crate::renderer::content::KeyboardContent::new("BR", "Brasil").unwrap(),
        );
        assert_eq!(
            Osd::size_for(&config, &kb),
            (config.geometry.width, config.geometry.height)
        );
        // Level width is configured, but its height is content-driven now.
        let lv = Content::level(crate::level::LevelKind::Brightness, 40);
        let (level_w, level_h) = Osd::size_for(&config, &lv);
        assert_eq!(level_w, config.level.width);
        assert!(
            level_h < config.level.height,
            "level surface height {level_h} must be smaller than the configured square {}",
            config.level.height
        );
        assert_ne!(
            Osd::size_for(&config, &kb),
            Osd::size_for(&config, &lv),
            "keyboard and level must request different surface sizes"
        );
    }

    // ------------------------------------------------------------------
    // Revision, frame cache, and end-to-end pipeline
    // ------------------------------------------------------------------

    use crate::icon_provider::{IconFailureKind, IconProvider};
    use crate::icons::IconService;
    use crate::level::LevelKind;
    use crate::renderer::content::KeyboardContent;
    use cairo::Format;

    fn kb(acronym: &str, name: &str) -> Content {
        Content::Keyboard(KeyboardContent::new(acronym, name).unwrap())
    }

    fn cache(width: i32, height: i32, scale: u32, revision: u64) -> FrameCache {
        FrameCache {
            surface: ImageSurface::create(Format::ARgb32, 4, 4).unwrap(),
            width,
            height,
            scale,
            revision,
        }
    }

    fn frame_pixels(surface: &ImageSurface) -> Vec<u8> {
        let mut pixels = Vec::new();
        surface
            .with_data(|data| pixels.extend_from_slice(data))
            .unwrap();
        pixels
    }

    fn real_provider() -> Option<SystemIconProvider> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../icons/theos-default");
        if !path.join("manifest.json").is_file() {
            return None;
        }
        IconService::with_theme_path(&path)
            .ok()
            .map(SystemIconProvider::from_service)
    }

    #[test]
    fn d01_initial_revision_is_one() {
        assert_eq!(INITIAL_CONTENT_REVISION, 1);
    }

    #[test]
    fn d02_identical_content_does_not_bump_revision() {
        let a = kb("BR", "Brasil");
        let b = kb("BR", "Brasil");
        assert_eq!(a, b);
        assert_eq!(next_revision(1, a != b), 1);
    }

    #[test]
    fn d03_changed_acronym_bumps_revision() {
        let a = kb("BR", "Brasil");
        let b = kb("US", "English");
        assert_eq!(next_revision(1, a != b), 2);
    }

    #[test]
    fn d04_changed_label_bumps_revision() {
        let a = kb("BR", "Brasil");
        let b = kb("BR", "Brazil");
        assert_eq!(next_revision(1, a != b), 2);
    }

    #[test]
    fn d05_equal_reconstruction_does_not_bump() {
        let a = kb("BR", "Brasil");
        let b = kb("BR", "Brasil");
        assert_eq!(next_revision(1, a != b), 1);
    }

    #[test]
    fn d06_returning_to_a_previous_value_bumps_again() {
        let a = kb("BR", "Brasil");
        let b = kb("US", "English");

        let mut revision = INITIAL_CONTENT_REVISION;
        revision = next_revision(revision, a != b);
        assert_eq!(revision, 2);
        revision = next_revision(revision, b != a);
        assert_eq!(revision, 3);
    }

    #[test]
    fn d07_content_kind_change_bumps_revision() {
        let keyboard = kb("BR", "Brasil");
        let level = Content::level(LevelKind::Volume, 50);
        assert_ne!(keyboard, level);
        assert_eq!(next_revision(1, keyboard != level), 2);
    }

    #[test]
    fn d08_revision_wraps_deterministically() {
        assert_eq!(next_revision(u64::MAX, true), 0);
    }

    #[test]
    fn d09_dynamic_to_fallback_bumps_revision() {
        let supported = kb("BR", "Brasil");
        let unsupported = kb("ABCDEFGHI", "Long");
        assert_eq!(next_revision(1, supported != unsupported), 2);
    }

    #[test]
    fn d10_fallback_to_dynamic_bumps_revision() {
        let unsupported = kb("ABCDEFGHI", "Long");
        let supported = kb("BR", "Brasil");
        assert_eq!(next_revision(1, unsupported != supported), 2);
    }

    #[test]
    fn d11_keyboard_provider_failure_is_reported_and_falls_back() {
        let mut config = default_config();
        config.icon.theme_path = Some(std::path::PathBuf::from("/nonexistent/osd-theme"));
        let provider = icon_provider_for(&kb("BR", "Brasil"), &config);
        assert!(!provider.is_enabled());
        assert!(provider.last_failure().is_none());
    }

    #[test]
    fn d12_non_keyboard_provider_failure_stays_quiet_and_falls_back() {
        let mut config = default_config();
        config.icon.theme_path = Some(std::path::PathBuf::from("/nonexistent/osd-theme"));
        let provider = icon_provider_for(&Content::level(LevelKind::Volume, 50), &config);
        assert!(!provider.is_enabled());
    }

    #[test]
    fn d13_configured_theme_enables_the_provider() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../icons/theos-default");
        if !path.join("manifest.json").is_file() {
            eprintln!("skipping: default collection not present");
            return;
        }
        let mut config = default_config();
        config.icon.theme_path = Some(path);
        let provider = icon_provider_for(&kb("BR", "Brasil"), &config);
        assert!(provider.is_enabled());
    }

    #[test]
    fn e01_frame_cache_matches_identical_parameters() {
        assert!(cache(300, 90, 1, 1).matches(300, 90, 1, 1));
    }

    #[test]
    fn e02_revision_change_invalidates() {
        assert!(!cache(300, 90, 1, 1).matches(300, 90, 1, 2));
    }

    #[test]
    fn e03_width_change_invalidates() {
        assert!(!cache(300, 90, 1, 1).matches(320, 90, 1, 1));
    }

    #[test]
    fn e04_height_change_invalidates() {
        assert!(!cache(300, 90, 1, 1).matches(300, 100, 1, 1));
    }

    #[test]
    fn e05_scale_change_invalidates() {
        assert!(!cache(300, 90, 1, 1).matches(300, 90, 2, 1));
    }

    #[test]
    fn e06_identical_parameters_reuse_the_frame() {
        let cached = cache(300, 90, 1, 7);
        assert!(cached.matches(300, 90, 1, 7));
    }

    #[test]
    fn e12_every_dimension_must_match_exactly() {
        let cached = cache(300, 90, 1, 1);
        for width in [300, 320] {
            for height in [90, 100] {
                for scale in [1, 2] {
                    for revision in [1, 2] {
                        let expected = width == 300 && height == 90 && scale == 1 && revision == 1;
                        assert_eq!(
                            cached.matches(width, height, scale, revision),
                            expected,
                            "{width}x{height} scale {scale} revision {revision}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn h01_frame_and_raster_caches_are_independent() {
        let Some(mut icons) = real_provider() else {
            eprintln!("skipping: default collection not present");
            return;
        };
        let mut renderer = Renderer::new(Config::default());
        let mut frame: Option<FrameCache> = None;

        let a = kb("BR", "Brasil");
        let b = kb("US", "English");

        ensure_cached_frame(&mut frame, &mut renderer, &a, 300, 90, 1, 1, &mut icons).unwrap();
        assert_eq!(icons.request_count(), 1);
        let first = frame_pixels(&frame.as_ref().unwrap().surface);

        ensure_cached_frame(&mut frame, &mut renderer, &b, 300, 90, 1, 2, &mut icons).unwrap();
        assert_eq!(icons.request_count(), 2);
        let second = frame_pixels(&frame.as_ref().unwrap().surface);
        assert_ne!(first, second, "layout change must alter the frame");

        ensure_cached_frame(&mut frame, &mut renderer, &a, 300, 90, 1, 3, &mut icons).unwrap();
        assert_eq!(icons.request_count(), 3);
        assert!(
            icons.last_raster_cache_hit(),
            "returning to BR must reuse the rasterized icon"
        );
        assert_eq!(frame_pixels(&frame.as_ref().unwrap().surface), first);

        // Same revision: the frame cache must skip the provider entirely.
        ensure_cached_frame(&mut frame, &mut renderer, &a, 300, 90, 1, 3, &mut icons).unwrap();
        assert_eq!(icons.request_count(), 3);
    }

    #[test]
    fn h02_failed_dynamic_icon_still_builds_a_frame() {
        let Some(mut icons) = real_provider() else {
            eprintln!("skipping: default collection not present");
            return;
        };
        let mut renderer = Renderer::new(Config::default());
        let mut frame: Option<FrameCache> = None;
        let unsupported = kb("ABCDEFGHI", "Long layout");

        ensure_cached_frame(
            &mut frame,
            &mut renderer,
            &unsupported,
            300,
            90,
            1,
            1,
            &mut icons,
        )
        .unwrap();

        assert!(frame.is_some(), "a failed icon must not abort the frame");
        assert_eq!(icons.request_count(), 1);
        assert_eq!(
            icons.last_failure().map(|failure| failure.kind()),
            Some(IconFailureKind::Preparation)
        );
        assert!(
            frame_pixels(&frame.as_ref().unwrap().surface)
                .iter()
                .any(|byte| *byte != 0),
            "fallback frame must not be blank"
        );
    }

    // ------------------------------------------------------------------
    // Phase 3: volume/brightness equality, revision, frame, raster cache
    // ------------------------------------------------------------------

    use crate::level::{LevelContent, MuteState};

    fn lvl(kind: LevelKind, percent: u8, mute: MuteState) -> Content {
        Content::Level(LevelContent::new(kind, percent).with_mute(mute))
    }

    #[test]
    fn f01_mute_only_change_differs_in_content() {
        let unmuted = lvl(LevelKind::Volume, 50, MuteState::Unmuted);
        let muted = lvl(LevelKind::Volume, 50, MuteState::Muted);
        assert_ne!(unmuted, muted);
    }

    #[test]
    fn f02_mute_only_change_bumps_the_revision() {
        let unmuted = lvl(LevelKind::Volume, 50, MuteState::Unmuted);
        let muted = lvl(LevelKind::Volume, 50, MuteState::Muted);
        assert_eq!(next_revision(1, unmuted != muted), 2);
    }

    #[test]
    fn f03_identical_volume_state_does_not_bump() {
        let a = lvl(LevelKind::Volume, 50, MuteState::Muted);
        let b = lvl(LevelKind::Volume, 50, MuteState::Muted);
        assert_eq!(a, b);
        assert_eq!(next_revision(1, a != b), 1);
    }

    #[test]
    fn f04_zero_volume_mute_transition_bumps_the_revision() {
        let unmuted = lvl(LevelKind::Volume, 0, MuteState::Unmuted);
        let muted = lvl(LevelKind::Volume, 0, MuteState::Muted);
        assert!(unmuted != muted);
        assert_eq!(next_revision(1, unmuted != muted), 2);
    }

    #[test]
    fn f05_volume_level_change_bumps_the_revision() {
        let a = lvl(LevelKind::Volume, 40, MuteState::Unmuted);
        let b = lvl(LevelKind::Volume, 70, MuteState::Unmuted);
        assert_eq!(next_revision(1, a != b), 2);
    }

    #[test]
    fn f06_brightness_level_change_bumps_the_revision() {
        let a = lvl(LevelKind::Brightness, 40, MuteState::Unmuted);
        let b = lvl(LevelKind::Brightness, 70, MuteState::Unmuted);
        assert_eq!(next_revision(1, a != b), 2);
    }

    #[test]
    fn f07_volume_to_brightness_bumps_the_revision() {
        let a = lvl(LevelKind::Volume, 40, MuteState::Unmuted);
        let b = lvl(LevelKind::Brightness, 40, MuteState::Unmuted);
        assert_eq!(next_revision(1, a != b), 2);
    }

    #[test]
    fn f08_mute_change_invalidates_the_frame_cache() {
        assert!(!cache(220, 220, 1, 1).matches(220, 220, 1, 2));
    }

    #[test]
    fn f09_size_and_scale_still_invalidate_the_frame_cache() {
        assert!(!cache(220, 220, 1, 1).matches(240, 220, 1, 1));
        assert!(!cache(220, 220, 1, 1).matches(220, 240, 1, 1));
        assert!(!cache(220, 220, 1, 1).matches(220, 220, 2, 1));
    }

    #[test]
    fn f10_identical_parameters_still_reuse_the_frame_cache() {
        assert!(cache(220, 220, 1, 3).matches(220, 220, 1, 3));
    }

    #[test]
    fn f11_volume_raster_survives_frame_invalidation() {
        let Some(mut icons) = real_provider() else {
            eprintln!("skipping: default collection not present");
            return;
        };
        let mut renderer = Renderer::new(Config::default());
        let mut frame: Option<FrameCache> = None;

        let a = lvl(LevelKind::Volume, 20, MuteState::Unmuted);
        let b = lvl(LevelKind::Volume, 60, MuteState::Unmuted);

        ensure_cached_frame(&mut frame, &mut renderer, &a, 220, 220, 1, 1, &mut icons).unwrap();
        let first = frame_pixels(&frame.as_ref().unwrap().surface);
        ensure_cached_frame(&mut frame, &mut renderer, &b, 220, 220, 1, 2, &mut icons).unwrap();
        let second = frame_pixels(&frame.as_ref().unwrap().surface);
        assert_ne!(first, second, "volume change must alter the frame");

        ensure_cached_frame(&mut frame, &mut renderer, &a, 220, 220, 1, 3, &mut icons).unwrap();
        assert_eq!(icons.request_count(), 3);
        assert!(
            icons.last_raster_cache_hit(),
            "returning to a volume state must reuse its raster"
        );
        assert_eq!(frame_pixels(&frame.as_ref().unwrap().surface), first);
    }

    #[test]
    fn f12_brightness_raster_survives_frame_invalidation() {
        let Some(mut icons) = real_provider() else {
            eprintln!("skipping: default collection not present");
            return;
        };
        let mut renderer = Renderer::new(Config::default());
        let mut frame: Option<FrameCache> = None;

        let a = lvl(LevelKind::Brightness, 20, MuteState::Unmuted);
        let b = lvl(LevelKind::Brightness, 80, MuteState::Unmuted);

        ensure_cached_frame(&mut frame, &mut renderer, &a, 220, 220, 1, 1, &mut icons).unwrap();
        let first = frame_pixels(&frame.as_ref().unwrap().surface);
        ensure_cached_frame(&mut frame, &mut renderer, &b, 220, 220, 1, 2, &mut icons).unwrap();
        assert_ne!(first, frame_pixels(&frame.as_ref().unwrap().surface));

        ensure_cached_frame(&mut frame, &mut renderer, &a, 220, 220, 1, 3, &mut icons).unwrap();
        assert_eq!(icons.request_count(), 3);
        assert!(icons.last_raster_cache_hit());
        assert_eq!(frame_pixels(&frame.as_ref().unwrap().surface), first);
    }

    #[test]
    fn f13_mute_change_never_reuses_a_stale_frame() {
        let Some(mut icons) = real_provider() else {
            eprintln!("skipping: default collection not present");
            return;
        };
        let mut renderer = Renderer::new(Config::default());
        let mut frame: Option<FrameCache> = None;

        let unmuted = lvl(LevelKind::Volume, 0, MuteState::Unmuted);
        let muted = lvl(LevelKind::Volume, 0, MuteState::Muted);

        ensure_cached_frame(
            &mut frame,
            &mut renderer,
            &unmuted,
            220,
            220,
            1,
            1,
            &mut icons,
        )
        .unwrap();
        let before = frame_pixels(&frame.as_ref().unwrap().surface);
        ensure_cached_frame(
            &mut frame,
            &mut renderer,
            &muted,
            220,
            220,
            1,
            2,
            &mut icons,
        )
        .unwrap();
        let after = frame_pixels(&frame.as_ref().unwrap().surface);
        assert_ne!(before, after, "mute must not reuse the unmuted frame");
    }

    #[test]
    fn f14_fallback_to_dynamic_rebuilds_the_frame() {
        struct Toggle {
            failed: bool,
        }
        impl IconProvider for Toggle {
            fn provide(
                &mut self,
                _request: crate::icon_provider::IconRequest<'_>,
                width: u32,
                height: u32,
            ) -> Option<ImageSurface> {
                if !self.failed {
                    self.failed = true;
                    return None;
                }
                let surface =
                    ImageSurface::create(Format::ARgb32, width as i32, height as i32).unwrap();
                let cr = cairo::Context::new(&surface).unwrap();
                cr.set_source_rgba(1.0, 0.0, 0.0, 1.0);
                cr.paint().unwrap();
                Some(surface)
            }

            fn last_failure(&self) -> Option<&crate::icon_provider::IconFailure> {
                None
            }
        }

        let mut renderer = Renderer::new(Config::default());
        let mut frame: Option<FrameCache> = None;
        let mut icons = Toggle { failed: false };
        let content = lvl(LevelKind::Volume, 50, MuteState::Unmuted);

        ensure_cached_frame(
            &mut frame,
            &mut renderer,
            &content,
            220,
            220,
            1,
            1,
            &mut icons,
        )
        .unwrap();
        let fallback = frame_pixels(&frame.as_ref().unwrap().surface);
        ensure_cached_frame(
            &mut frame,
            &mut renderer,
            &content,
            220,
            220,
            1,
            2,
            &mut icons,
        )
        .unwrap();
        let dynamic = frame_pixels(&frame.as_ref().unwrap().surface);
        assert_ne!(fallback, dynamic);
    }
}
