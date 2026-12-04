use eframe::egui::{self, Color32, Rounding, UiBuilder, Vec2};
use std::time::Instant;

// ---------- Tunable Motion Constants ----------

/// Total duration (seconds) for an individual chunk's exit fade/slide.
pub const MOTION_EXIT_DURATION_SECS: f64 = 0.10;
/// Delay step (seconds) between consecutive chunks in reverse exit order.
pub const MOTION_EXIT_STAGGER_STEP_SECS: f64 = 0.016;
/// Upper cap (seconds) on total exit stagger spread across all chunks.
pub const MOTION_EXIT_MAX_STAGGER_SECS: f64 = 0.064;

/// Total duration (seconds) for an individual chunk's enter fade/slide.
pub const MOTION_ENTER_DURATION_SECS: f64 = 0.16;
/// Delay step (seconds) between consecutive chunks in forward enter order.
pub const MOTION_ENTER_STAGGER_STEP_SECS: f64 = 0.028;
/// Upper cap (seconds) on total enter stagger spread across all chunks.
pub const MOTION_ENTER_MAX_STAGGER_SECS: f64 = 0.14;

/// Subtle initial vertical glide offset (logical px) when a chunk enters.
pub const MOTION_ENTER_OFFSET_Y: f32 = 10.0;
/// Subtle initial horizontal glide offset (logical px) when a chunk enters.
pub const MOTION_ENTER_OFFSET_X: f32 = 0.0;
/// Subtle vertical glide offset (logical px) when a chunk exits.
pub const MOTION_EXIT_OFFSET_Y: f32 = -6.0;
/// Subtle horizontal glide offset (logical px) when a chunk exits.
pub const MOTION_EXIT_OFFSET_X: f32 = 0.0;

/// Target window-close fade duration (seconds).
pub const MOTION_CLOSE_DURATION_SECS: f64 = 0.12;
/// Hard failsafe timeout (seconds) guaranteeing close is never blocked.
pub const MOTION_CLOSE_FAILSAFE_TIMEOUT_SECS: f64 = 0.22;

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

#[inline]
fn ease_out_quad(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv
}

#[inline]
fn enter_stagger_step(total_chunks: usize) -> f64 {
    if total_chunks <= 1 {
        return 0.0;
    }
    let max_step = MOTION_ENTER_MAX_STAGGER_SECS / ((total_chunks - 1) as f64);
    MOTION_ENTER_STAGGER_STEP_SECS.min(max_step)
}

#[inline]
fn exit_stagger_step(total_chunks: usize) -> f64 {
    if total_chunks <= 1 {
        return 0.0;
    }
    let max_step = MOTION_EXIT_MAX_STAGGER_SECS / ((total_chunks - 1) as f64);
    MOTION_EXIT_STAGGER_STEP_SECS.min(max_step)
}

#[inline]
fn enter_total_duration(total_chunks: usize) -> f64 {
    let n = total_chunks.max(1);
    MOTION_ENTER_DURATION_SECS + ((n - 1) as f64) * enter_stagger_step(n)
}

#[inline]
fn exit_total_duration(total_chunks: usize) -> f64 {
    let n = total_chunks.max(1);
    MOTION_EXIT_DURATION_SECS + ((n - 1) as f64) * exit_stagger_step(n)
}

/// Phase of a page/tab chunk transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MotionPhase {
    #[default]
    Idle,
    Exiting,
    Entering,
}

/// Per-chunk animated visual state computed for a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkVisualState {
    pub alpha: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub animating: bool,
}

impl Default for ChunkVisualState {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            animating: false,
        }
    }
}

/// Thread-free, deterministic state machine driving staggered chunk transitions between tabs/pages.
///
/// Only triggers when `navigate_to` is called with a key different from `active_target()`;
/// scrolling, resizing, theme toggling, or ordinary repaints never re-trigger motion.
#[derive(Debug, Clone)]
pub struct ChunkMotionController {
    current_key: u8,
    pending_target: Option<u8>,
    phase: MotionPhase,
    phase_started_at: f64,
    reduced_motion: bool,
    last_known_chunk_count: usize,
    last_time: f64,
}

impl ChunkMotionController {
    pub fn new(initial_key: u8, reduced_motion: bool) -> Self {
        Self {
            current_key: initial_key,
            pending_target: None,
            phase: MotionPhase::Idle,
            phase_started_at: 0.0,
            reduced_motion,
            last_known_chunk_count: 1,
            last_time: 0.0,
        }
    }

    pub fn current_key(&self) -> u8 {
        self.current_key
    }

    pub fn pending_target(&self) -> Option<u8> {
        self.pending_target
    }

    /// Logical destination tab/page key (either pending exit target or active current key).
    pub fn active_target(&self) -> u8 {
        self.pending_target.unwrap_or(self.current_key)
    }

    pub fn phase(&self) -> MotionPhase {
        self.phase
    }

    pub fn is_reduced_motion(&self) -> bool {
        self.reduced_motion
    }

    pub fn is_animating(&self) -> bool {
        self.phase != MotionPhase::Idle
    }

    /// Updates `reduced_motion`. Enabling reduced motion immediately settles any in-flight transition.
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.reduced_motion = reduced;
        if reduced {
            if let Some(next) = self.pending_target.take() {
                self.current_key = next;
            }
            self.phase = MotionPhase::Idle;
        }
    }

    /// Begins a transition to `target_key` if and only if `target_key != self.active_target()`.
    ///
    /// - Re-clicking the active tab, scrolling, or resizing will see `target_key == active_target()`
    ///   and return `false` without starting or restarting animation.
    /// - Clicking a third tab mid-exit cleanly overwrites `pending_target` without leaking timers.
    pub fn navigate_to(&mut self, target_key: u8, now: f64, sound_enabled: bool) -> bool {
        self.navigate_to_with_volume(target_key, now, sound_enabled, 0.65)
    }

    pub fn navigate_to_with_volume(
        &mut self,
        target_key: u8,
        now: f64,
        sound_enabled: bool,
        sound_volume: f32,
    ) -> bool {
        self.last_time = now;
        if target_key == self.active_target() {
            return false;
        }

        play_chunk_nav_sound_with_volume(sound_enabled, sound_volume);

        if self.reduced_motion {
            self.current_key = target_key;
            self.pending_target = None;
            self.phase = MotionPhase::Idle;
            self.phase_started_at = now;
            return true;
        }

        match self.phase {
            MotionPhase::Idle | MotionPhase::Entering => {
                self.pending_target = Some(target_key);
                self.phase = MotionPhase::Exiting;
                self.phase_started_at = now;
            }
            MotionPhase::Exiting => {
                if target_key == self.current_key {
                    // User switched back to the still-rendered page mid-exit: smoothly enter it.
                    self.pending_target = None;
                    self.phase = MotionPhase::Entering;
                    self.phase_started_at = now;
                } else {
                    self.pending_target = Some(target_key);
                }
            }
        }
        true
    }

    /// Optional initial entrance animation (e.g. first paint of app) when `reduced_motion == false`.
    pub fn trigger_initial_enter(&mut self, key: u8, now: f64) {
        self.current_key = key;
        self.pending_target = None;
        self.last_time = now;
        self.phase_started_at = now;
        self.phase = if self.reduced_motion {
            MotionPhase::Idle
        } else {
            MotionPhase::Entering
        };
    }

    /// Advances the deterministic transition timeline to `now` (seconds).
    pub fn advance(&mut self, now: f64) -> MotionPhase {
        self.last_time = now;
        if self.reduced_motion {
            if let Some(next) = self.pending_target.take() {
                self.current_key = next;
            }
            self.phase = MotionPhase::Idle;
            return self.phase;
        }

        let elapsed = (now - self.phase_started_at).max(0.0);
        match self.phase {
            MotionPhase::Idle => {}
            MotionPhase::Exiting => {
                let exit_dur = exit_total_duration(self.last_known_chunk_count);
                if elapsed >= exit_dur {
                    if let Some(next) = self.pending_target.take() {
                        self.current_key = next;
                    }
                    let overflow = (elapsed - exit_dur).min(0.032);
                    self.phase = MotionPhase::Entering;
                    self.phase_started_at = now - overflow;
                }
            }
            MotionPhase::Entering => {
                let enter_dur = enter_total_duration(self.last_known_chunk_count);
                if elapsed >= enter_dur {
                    self.phase = MotionPhase::Idle;
                }
            }
        }
        self.phase
    }

    /// Advances motion using `ctx` frame time and requests repaint ONLY while not `Idle`.
    pub fn tick(&mut self, ctx: &egui::Context) -> MotionPhase {
        let now = ctx.input(|i| i.time);
        let phase = self.advance(now);
        if phase != MotionPhase::Idle {
            ctx.request_repaint();
        }
        phase
    }

    /// Pure calculation of visual opacity and glide offset for `chunk_index` in `0..total_chunks`.
    ///
    /// - `Entering`: forward stagger (`0` enters first, `total - 1` enters last).
    /// - `Exiting`: reverse stagger (`total - 1` exits first, `0` exits last).
    /// - `Idle` or `reduced_motion`: identity (`alpha = 1.0`, zero offset, `animating = false`).
    pub fn chunk_state_at(
        &self,
        chunk_index: usize,
        total_chunks: usize,
        now: f64,
    ) -> ChunkVisualState {
        if self.reduced_motion || self.phase == MotionPhase::Idle {
            return ChunkVisualState::default();
        }
        let total = total_chunks.max(1);
        let idx = chunk_index.min(total - 1);
        let raw_elapsed = (now - self.phase_started_at).max(0.0);

        match self.phase {
            MotionPhase::Idle => ChunkVisualState::default(),
            MotionPhase::Entering => {
                let delay = (idx as f64) * enter_stagger_step(total);
                let t = ((raw_elapsed - delay) / MOTION_ENTER_DURATION_SECS).clamp(0.0, 1.0) as f32;
                let eased = ease_out_cubic(t);
                ChunkVisualState {
                    alpha: eased,
                    offset_x: MOTION_ENTER_OFFSET_X * (1.0 - eased),
                    offset_y: MOTION_ENTER_OFFSET_Y * (1.0 - eased),
                    animating: true,
                }
            }
            MotionPhase::Exiting => {
                let rev_idx = (total - 1) - idx;
                let delay = (rev_idx as f64) * exit_stagger_step(total);
                let t = ((raw_elapsed - delay) / MOTION_EXIT_DURATION_SECS).clamp(0.0, 1.0) as f32;
                let eased = ease_out_quad(t);
                ChunkVisualState {
                    alpha: (1.0 - eased).clamp(0.0, 1.0),
                    offset_x: MOTION_EXIT_OFFSET_X * eased,
                    offset_y: MOTION_EXIT_OFFSET_Y * eased,
                    animating: true,
                }
            }
        }
    }

    /// Wraps a UI chunk with staggered opacity + layout-preserving offset.
    ///
    /// Widget IDs stay stable across `Idle`/`Exiting`/`Entering` because the chunk always uses
    /// the same deterministic child `id_salt`, and parent layout advances by the unshifted height
    /// so `ScrollArea` height never jumps mid-animation.
    pub fn paint_chunk<R>(
        &mut self,
        ui: &mut egui::Ui,
        chunk_index: usize,
        total_chunks: usize,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        self.last_known_chunk_count = total_chunks.max(1);
        let now = ui.ctx().input(|i| i.time);
        let state = self.chunk_state_at(chunk_index, total_chunks, now);
        let delta = if state.animating {
            Vec2::new(state.offset_x, state.offset_y)
        } else {
            Vec2::ZERO
        };

        let base_rect = ui.available_rect_before_wrap();
        let shifted_rect = base_rect.translate(delta);
        let mut child_ui = ui.new_child(
            UiBuilder::new()
                .id_salt(("vn_motion_chunk", chunk_index))
                .max_rect(shifted_rect),
        );
        if state.animating {
            child_ui.multiply_opacity(state.alpha);
        }
        let out = add(&mut child_ui);
        let allocated_rect = child_ui.min_rect().translate(-delta);
        ui.advance_cursor_after_rect(allocated_rect);
        out
    }
}

/// Output of `CloseSequence::update`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloseUpdate {
    pub should_close_now: bool,
    pub opacity: f32,
    pub offset_y: f32,
}

/// Safe, non-blocking window-close fade sequence with failsafe timeout and force-close support.
#[derive(Debug, Clone, Default)]
pub struct CloseSequence {
    active: bool,
    forced: bool,
    completed: bool,
    has_active_modal: bool,
    started_at: f64,
    started_wall: Option<Instant>,
}

impl CloseSequence {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_closing(&self) -> bool {
        self.active && !self.completed && !self.forced
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Starts (or forces) close sequence. Returns `true` when the app should close immediately.
    ///
    /// - Calling again while already closing (`force_close`) completes immediately.
    /// - `reduced_motion == true` completes immediately.
    pub fn begin_close(
        &mut self,
        now: f64,
        has_active_modal: bool,
        reduced_motion: bool,
    ) -> bool {
        if self.active {
            self.forced = true;
            self.completed = true;
            return true;
        }
        self.active = true;
        self.has_active_modal = has_active_modal;
        self.started_at = now;
        self.started_wall = Some(Instant::now());
        if reduced_motion {
            self.completed = true;
            return true;
        }
        false
    }

    pub fn force_close(&mut self) {
        self.active = true;
        self.forced = true;
        self.completed = true;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Evaluates close progress at `now` (seconds) and enforces the `>= 0.22s` failsafe timeout.
    pub fn update(&mut self, now: f64) -> CloseUpdate {
        if !self.active {
            return CloseUpdate {
                should_close_now: false,
                opacity: 1.0,
                offset_y: 0.0,
            };
        }
        if self.forced || self.completed {
            return CloseUpdate {
                should_close_now: true,
                opacity: 0.0,
                offset_y: MOTION_EXIT_OFFSET_Y,
            };
        }

        let sim_elapsed = (now - self.started_at).max(0.0);
        let wall_elapsed = self
            .started_wall
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        if sim_elapsed >= MOTION_CLOSE_FAILSAFE_TIMEOUT_SECS
            || wall_elapsed >= MOTION_CLOSE_FAILSAFE_TIMEOUT_SECS
        {
            self.completed = true;
            return CloseUpdate {
                should_close_now: true,
                opacity: 0.0,
                offset_y: MOTION_EXIT_OFFSET_Y,
            };
        }

        let target_dur = if self.has_active_modal {
            MOTION_CLOSE_DURATION_SECS * 0.65
        } else {
            MOTION_CLOSE_DURATION_SECS
        };
        if sim_elapsed >= target_dur {
            self.completed = true;
            return CloseUpdate {
                should_close_now: true,
                opacity: 0.0,
                offset_y: MOTION_EXIT_OFFSET_Y,
            };
        }

        let t = (sim_elapsed / target_dur).clamp(0.0, 1.0) as f32;
        let eased = ease_out_quad(t);
        CloseUpdate {
            should_close_now: false,
            opacity: (1.0 - eased).clamp(0.0, 1.0),
            offset_y: -4.0 * eased,
        }
    }

    /// Drives close repaint & subtle top-level fade overlay; returns `true` once ready to exit.
    pub fn tick_and_paint(&mut self, ctx: &egui::Context, bg_color: Color32) -> bool {
        if !self.active {
            return false;
        }
        let now = ctx.input(|i| i.time);
        let upd = self.update(now);
        if upd.should_close_now {
            return true;
        }
        let fade_alpha = ((1.0 - upd.opacity) * 210.0).round().clamp(0.0, 255.0) as u8;
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("vn_close_fade_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .interactable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                let col = Color32::from_rgba_unmultiplied(
                    bg_color.r(),
                    bg_color.g(),
                    bg_color.b(),
                    fade_alpha,
                );
                ui.painter()
                    .rect_filled(screen, Rounding::ZERO, col);
            });
        ctx.request_repaint();
        false
    }
}

/// Optional subtle navigation feedback sound.
///
/// Strictly a no-op when `enabled == false` (the default) or inside `#[cfg(test)]`.
/// On Windows, uses non-blocking asynchronous `PlaySoundW` (`SND_ALIAS | SND_ASYNC | SND_NODEFAULT | SND_NOSTOP`)
/// without spawning background threads.
/// Synthesizes Sample #2 ("pop nhẹ"): 75 ms, 48 kHz 16-bit mono PCM, continuous-phase pure sine
/// (`380 Hz -> 620 Hz`), smooth cosine attack, exponential decay, zero-crossing endpoints, and zero clipping.
pub fn build_pop_nav_pcm(volume: f32) -> Vec<i16> {
    let sample_rate: u32 = 48_000;
    let tone_samples: usize = 3_600; // 75 ms clean pop
    let vol = volume.clamp(0.0, 1.0);
    let mut raw: Vec<f32> = Vec::with_capacity(tone_samples);
    let mut phase: f32 = 0.0;
    let attack_samples = (sample_rate as f32 * 0.004).max(1.0);

    for i in 0..tone_samples {
        let t = i as f32 / sample_rate as f32;
        let f = 380.0 + 240.0 * (1.0 - (-t / 0.011).exp()) * (-t / 0.045).exp();
        phase += 2.0 * std::f32::consts::PI * f / sample_rate as f32;
        let atk = 0.5 * (1.0 - (std::f32::consts::PI * (i as f32 / attack_samples).min(1.0)).cos());
        let dec = (-t / 0.020).exp();
        raw.push(phase.sin() * atk * dec);
    }

    let fade_tail = (sample_rate as usize * 8) / 1000;
    for i in 0..fade_tail.min(tone_samples) {
        raw[tone_samples - 1 - i] *= i as f32 / fade_tail as f32;
    }
    let mean = raw.iter().sum::<f32>() / tone_samples as f32;
    for s in &mut raw {
        *s -= mean;
    }
    raw[0] = 0.0;
    raw[tone_samples - 1] = 0.0;

    let rms = (raw.iter().map(|s| s * s).sum::<f32>() / tone_samples as f32).sqrt();
    let mut scale = (0.145 * vol) / rms.max(1e-9);
    let peak = raw.iter().map(|s| s.abs()).fold(0.0_f32, f32::max) * scale;
    let max_peak = 0.55 * vol;
    if peak > max_peak && peak > 0.0 {
        scale *= max_peak / peak;
    }

    raw.into_iter()
        .map(|s| ((s * scale).clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)
        .collect()
}

pub fn build_pop_nav_wav(volume: f32) -> Vec<u8> {
    let sample_rate: u32 = 48_000;
    let pcm = build_pop_nav_pcm(volume);
    let data_bytes: u32 = (pcm.len() * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for s in pcm {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    buf
}

fn should_allow_sound_rate_limit(
    last_played: &mut Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    if let Some(prev) = *last_played {
        if now.duration_since(prev) < std::time::Duration::from_millis(65) {
            return false;
        }
    }
    *last_played = Some(now);
    true
}

pub fn play_chunk_nav_sound(enabled: bool) {
    play_chunk_nav_sound_with_volume(enabled, 0.85);
}

pub fn play_chunk_nav_sound_with_volume(enabled: bool, volume: f32) {
    if !enabled || volume <= 0.005 {
        return;
    }
    #[cfg(all(target_os = "windows", not(test)))]
    {
        use std::sync::mpsc::{self, SyncSender};
        use std::sync::{Mutex, OnceLock};

        static LAST_PLAY: OnceLock<Mutex<Option<std::time::Instant>>> = OnceLock::new();
        let gate = LAST_PLAY.get_or_init(|| Mutex::new(None));
        if let Ok(mut g) = gate.lock() {
            if !should_allow_sound_rate_limit(&mut g, std::time::Instant::now()) {
                return;
            }
        }

        static AUDIO_TX: OnceLock<SyncSender<u8>> = OnceLock::new();
        let tx = AUDIO_TX.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<u8>(1);
            let _ = std::thread::Builder::new()
                .name("vn-ui-audio".into())
                .spawn(move || {
                    #[repr(C)]
                    struct WaveFormatEx {
                        w_format_tag: u16,
                        n_channels: u16,
                        n_samples_per_sec: u32,
                        n_avg_bytes_per_sec: u32,
                        n_block_align: u16,
                        w_bits_per_sample: u16,
                        cb_size: u16,
                    }
                    #[repr(C)]
                    struct WaveHdr {
                        lp_data: *mut i16,
                        dw_buffer_length: u32,
                        dw_bytes_recorded: u32,
                        dw_user: usize,
                        dw_flags: u32,
                        dw_loops: u32,
                        lp_next: *mut WaveHdr,
                        reserved: usize,
                    }
                    #[link(name = "winmm")]
                    extern "system" {
                        fn waveOutOpen(
                            phwo: *mut isize,
                            u_device_id: u32,
                            pwfx: *const WaveFormatEx,
                            dw_callback: usize,
                            dw_instance: usize,
                            fdw_open: u32,
                        ) -> u32;
                        fn waveOutPrepareHeader(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
                        fn waveOutWrite(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
                        fn waveOutUnprepareHeader(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
                        fn waveOutReset(hwo: isize) -> u32;
                        fn waveOutClose(hwo: isize) -> u32;
                    }
                    const WAVE_MAPPER: u32 = u32::MAX;
                    const WHDR_DONE: u32 = 0x0000_0001;

                    let fmt = WaveFormatEx {
                        w_format_tag: 1, // WAVE_FORMAT_PCM
                        n_channels: 1,
                        n_samples_per_sec: 48_000,
                        n_avg_bytes_per_sec: 96_000,
                        n_block_align: 2,
                        w_bits_per_sample: 16,
                        cb_size: 0,
                    };

                    let mut hwo: isize = 0;
                    let mut cached_vol: u8 = 255;
                    let mut cached_pcm: Vec<i16> = Vec::new();
                    // Pre-build default 85% buffer once on audio thread
                    cached_vol = 85;
                    cached_pcm = build_pop_nav_pcm(0.85);

                    while let Ok(q_vol) = rx.recv() {
                        if q_vol != cached_vol || cached_pcm.is_empty() {
                            cached_vol = q_vol;
                            cached_pcm = build_pop_nav_pcm(q_vol as f32 / 100.0);
                        }
                        if hwo == 0 {
                            let res = unsafe {
                                waveOutOpen(&mut hwo, WAVE_MAPPER, &fmt, 0, 0, 0)
                            };
                            if res != 0 {
                                hwo = 0;
                                continue;
                            }
                            // Send 15 ms silent warm-up once when opening the device
                            let mut warm = vec![0i16; 720];
                            let mut wh = WaveHdr {
                                lp_data: warm.as_mut_ptr(),
                                dw_buffer_length: (warm.len() * 2) as u32,
                                dw_bytes_recorded: 0,
                                dw_user: 0,
                                dw_flags: 0,
                                dw_loops: 0,
                                lp_next: std::ptr::null_mut(),
                                reserved: 0,
                            };
                            unsafe {
                                if waveOutPrepareHeader(hwo, &mut wh, std::mem::size_of::<WaveHdr>() as u32) == 0 {
                                    let _ = waveOutWrite(hwo, &mut wh, std::mem::size_of::<WaveHdr>() as u32);
                                    for _ in 0..20 {
                                        if (wh.dw_flags & WHDR_DONE) != 0 {
                                            break;
                                        }
                                        std::thread::sleep(std::time::Duration::from_millis(2));
                                    }
                                    let _ = waveOutUnprepareHeader(hwo, &mut wh, std::mem::size_of::<WaveHdr>() as u32);
                                }
                            }
                        }

                        let mut hdr = WaveHdr {
                            lp_data: cached_pcm.as_mut_ptr(),
                            dw_buffer_length: (cached_pcm.len() * 2) as u32,
                            dw_bytes_recorded: 0,
                            dw_user: 0,
                            dw_flags: 0,
                            dw_loops: 0,
                            lp_next: std::ptr::null_mut(),
                            reserved: 0,
                        };
                        unsafe {
                            let _ = waveOutReset(hwo);
                            if waveOutPrepareHeader(hwo, &mut hdr, std::mem::size_of::<WaveHdr>() as u32) == 0 {
                                let wr = waveOutWrite(hwo, &mut hdr, std::mem::size_of::<WaveHdr>() as u32);
                                if wr == 0 {
                                    for _ in 0..80 {
                                        if (hdr.dw_flags & WHDR_DONE) != 0 {
                                            break;
                                        }
                                        std::thread::sleep(std::time::Duration::from_millis(3));
                                    }
                                } else {
                                    let _ = waveOutClose(hwo);
                                    hwo = 0;
                                }
                                let _ = waveOutUnprepareHeader(hwo, &mut hdr, std::mem::size_of::<WaveHdr>() as u32);
                            }
                        }
                    }
                    if hwo != 0 {
                        unsafe {
                            let _ = waveOutClose(hwo);
                        }
                    }
                });
            tx
        });

        let q_vol = (volume.clamp(0.0, 1.0) * 100.0).round() as u8;
        let _ = tx.try_send(q_vol);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, RawInput, Rect};

    #[test]
    fn test_forward_enter_stagger_and_reverse_exit_stagger_order() {
        let mut ctrl = ChunkMotionController::new(0, false);
        assert_eq!(ctrl.phase(), MotionPhase::Idle);
        assert_eq!(ctrl.active_target(), 0);

        // Start navigating from 0 -> 1 at t = 1.0
        assert!(ctrl.navigate_to(1, 1.0, false));
        assert_eq!(ctrl.phase(), MotionPhase::Exiting);
        assert_eq!(ctrl.current_key(), 0);
        assert_eq!(ctrl.pending_target(), Some(1));
        assert_eq!(ctrl.active_target(), 1);

        // Reverse stagger during exit: last chunk (3) fades out BEFORE earlier chunks (2, 1, 0)
        let mid_exit = 1.0 + MOTION_EXIT_STAGGER_STEP_SECS * 1.5;
        let s0 = ctrl.chunk_state_at(0, 4, mid_exit);
        let s1 = ctrl.chunk_state_at(1, 4, mid_exit);
        let s2 = ctrl.chunk_state_at(2, 4, mid_exit);
        let s3 = ctrl.chunk_state_at(3, 4, mid_exit);
        assert!(s3.animating && s0.animating);
        assert!(
            s3.alpha < s2.alpha && s2.alpha <= s1.alpha && s1.alpha <= s0.alpha,
            "Exit must stagger in reverse order (3 -> 2 -> 1 -> 0): {:?}",
            (s0.alpha, s1.alpha, s2.alpha, s3.alpha)
        );
        assert!(s3.offset_y < 0.0, "Exiting chunk glides slightly upward");

        // Advance past exit duration -> transitions cleanly to Entering target 1
        let exit_done = 1.0 + exit_total_duration(1) + 0.002;
        assert_eq!(ctrl.advance(exit_done), MotionPhase::Entering);
        assert_eq!(ctrl.current_key(), 1);
        assert_eq!(ctrl.pending_target(), None);

        // Forward stagger during enter: chunk 0 enters BEFORE chunks 1, 2, 3
        let mid_enter = exit_done + MOTION_ENTER_STAGGER_STEP_SECS * 1.5;
        let e0 = ctrl.chunk_state_at(0, 4, mid_enter);
        let e1 = ctrl.chunk_state_at(1, 4, mid_enter);
        let e2 = ctrl.chunk_state_at(2, 4, mid_enter);
        let e3 = ctrl.chunk_state_at(3, 4, mid_enter);
        assert!(
            e0.alpha > e1.alpha && e1.alpha >= e2.alpha && e2.alpha >= e3.alpha,
            "Enter must stagger forward (0 -> 1 -> 2 -> 3): {:?}",
            (e0.alpha, e1.alpha, e2.alpha, e3.alpha)
        );
        assert!(e0.offset_y > 0.0 && e0.offset_y < MOTION_ENTER_OFFSET_Y);

        // Advance past full enter duration -> settles to Idle with identity visual state
        let all_done = exit_done + enter_total_duration(4) + 0.05;
        ctrl.last_known_chunk_count = 4;
        assert_eq!(ctrl.advance(all_done), MotionPhase::Idle);
        let idle = ctrl.chunk_state_at(2, 4, all_done);
        assert_eq!(idle, ChunkVisualState::default());
    }

    #[test]
    fn test_rapid_mid_flight_navigation_never_stalls_or_retriggers_on_same_tab_or_scroll() {
        let mut ctrl = ChunkMotionController::new(0, false);

        // Calling navigate_to with the current tab is a strict no-op (simulating scroll/resize/repaint)
        assert!(!ctrl.navigate_to(0, 0.5, true));
        assert_eq!(ctrl.phase(), MotionPhase::Idle);

        // Rapid switching: 0 -> 1 -> 2 -> 3 mid-exit
        assert!(ctrl.navigate_to(1, 1.0, false));
        assert!(ctrl.navigate_to(2, 1.02, false));
        assert!(ctrl.navigate_to(3, 1.04, false));
        assert_eq!(ctrl.phase(), MotionPhase::Exiting);
        assert_eq!(ctrl.active_target(), 3);
        assert_eq!(ctrl.pending_target(), Some(3));
        // Navigating to already-pending target 3 must NOT re-trigger
        assert!(!ctrl.navigate_to(3, 1.05, false));

        // Finish exit -> lands directly on target 3 without visiting intermediate tabs 1 or 2
        let t_enter = 1.0 + exit_total_duration(1) + 0.005;
        assert_eq!(ctrl.advance(t_enter), MotionPhase::Entering);
        assert_eq!(ctrl.current_key(), 3);
        assert_eq!(ctrl.pending_target(), None);

        // Switch mid-enter to tab 4 -> smoothly transitions back through Exiting -> Entering 4
        assert!(ctrl.navigate_to(4, t_enter + 0.03, false));
        assert_eq!(ctrl.phase(), MotionPhase::Exiting);
        assert_eq!(ctrl.active_target(), 4);

        let t_enter4 = t_enter + 0.03 + exit_total_duration(1) + 0.005;
        assert_eq!(ctrl.advance(t_enter4), MotionPhase::Entering);
        assert_eq!(ctrl.current_key(), 4);

        let t_idle4 = t_enter4 + enter_total_duration(1) + 0.02;
        assert_eq!(ctrl.advance(t_idle4), MotionPhase::Idle);
        assert!(!ctrl.is_animating());

        // Switching back to the currently-exiting tab mid-exit smoothly enters it
        assert!(ctrl.navigate_to(5, t_idle4 + 1.0, false));
        assert_eq!(ctrl.phase(), MotionPhase::Exiting);
        assert!(ctrl.navigate_to(4, t_idle4 + 1.02, false));
        assert_eq!(ctrl.phase(), MotionPhase::Entering);
        assert_eq!(ctrl.current_key(), 4);
        assert_eq!(ctrl.pending_target(), None);
    }

    #[test]
    fn test_reduced_motion_completes_instantly_and_paint_chunk_preserves_scroll_height() {
        let mut ctrl = ChunkMotionController::new(0, true);
        assert!(ctrl.navigate_to(2, 1.0, false));
        assert_eq!(ctrl.phase(), MotionPhase::Idle);
        assert_eq!(ctrl.current_key(), 2);
        assert_eq!(ctrl.chunk_state_at(0, 3, 1.0), ChunkVisualState::default());

        // Verify paint_chunk keeps stable layout height across Entering vs Idle in headless egui
        let ctx = egui::Context::default();
        let mut ctrl_anim = ChunkMotionController::new(0, false);

        // Warm up initial egui sizing/font pass in Idle before triggering motion
        for warm_t in [0.0_f64, 0.05] {
            let _ = ctx.run(
                RawInput {
                    time: Some(warm_t),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 400.0))),
                    ..Default::default()
                },
                |c| {
                    ctrl_anim.tick(c);
                    egui::CentralPanel::default().show(c, |ui| {
                        ctrl_anim.paint_chunk(ui, 0, 2, |ui| {
                            ui.label("Chunk 0");
                        });
                        ctrl_anim.paint_chunk(ui, 1, 2, |ui| {
                            ui.label("Chunk 1");
                        });
                    });
                },
            );
        }

        ctrl_anim.trigger_initial_enter(0, 0.2);

        let mut height_anim = 0.0_f32;
        let mut requested_during_anim = false;
        let out_anim = ctx.run(
            RawInput {
                time: Some(0.25),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 400.0))),
                ..Default::default()
            },
            |c| {
                ctrl_anim.tick(c);
                requested_during_anim = c.has_requested_repaint();
                egui::CentralPanel::default().show(c, |ui| {
                    ctrl_anim.paint_chunk(ui, 0, 2, |ui| {
                        ui.label("Chunk 0");
                    });
                    ctrl_anim.paint_chunk(ui, 1, 2, |ui| {
                        ui.label("Chunk 1");
                    });
                    height_anim = ui.min_rect().height();
                });
            },
        );
        // Should request repaint while still Entering
        assert!(requested_during_anim);
        assert!(out_anim.viewport_output.values().any(|v| v.repaint_delay.is_zero()));

        let _ = ctx.run(
            RawInput {
                time: Some(1.0),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 400.0))),
                ..Default::default()
            },
            |c| {
                ctrl_anim.tick(c);
                egui::CentralPanel::default().show(c, |ui| {
                    ctrl_anim.paint_chunk(ui, 0, 2, |ui| {
                        ui.label("Chunk 0");
                    });
                    ctrl_anim.paint_chunk(ui, 1, 2, |ui| {
                        ui.label("Chunk 1");
                    });
                    let height_idle = ui.min_rect().height();
                    assert!(
                        (height_anim - height_idle).abs() <= 1.0,
                        "Chunk animation must not alter parent layout height ({} vs {})",
                        height_anim,
                        height_idle
                    );
                });
            },
        );
        assert_eq!(ctrl_anim.phase(), MotionPhase::Idle);

        // Once settled in Idle, tick must NOT keep scheduling zero-delay repaints
        let mut requested_during_settled_idle = false;
        let out_idle_settled = ctx.run(
            RawInput {
                time: Some(1.1),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 400.0))),
                ..Default::default()
            },
            |c| {
                ctrl_anim.tick(c);
                requested_during_settled_idle = c.has_requested_repaint();
                egui::CentralPanel::default().show(c, |ui| {
                    ctrl_anim.paint_chunk(ui, 0, 2, |ui| {
                        ui.label("Chunk 0");
                    });
                    ctrl_anim.paint_chunk(ui, 1, 2, |ui| {
                        ui.label("Chunk 1");
                    });
                });
            },
        );
        assert!(!requested_during_settled_idle);
        assert!(!out_idle_settled
            .viewport_output
            .values()
            .any(|v| v.repaint_delay.is_zero()));
    }

    #[test]
    fn test_close_sequence_reduced_motion_second_press_and_failsafe_timeout() {
        // 1. Reduced motion completes immediately
        let mut seq_rm = CloseSequence::new();
        assert!(seq_rm.begin_close(10.0, false, true));
        assert!(seq_rm.update(10.0).should_close_now);

        // 2. Normal close starts fading and finishes cleanly by MOTION_CLOSE_DURATION_SECS
        let mut seq = CloseSequence::new();
        assert!(!seq.begin_close(1.0, false, false));
        assert!(seq.is_closing());
        let mid = seq.update(1.05);
        assert!(!mid.should_close_now);
        assert!(mid.opacity > 0.0 && mid.opacity < 1.0);
        let done = seq.update(1.0 + MOTION_CLOSE_DURATION_SECS + 0.005);
        assert!(done.should_close_now);

        // 3. Second close click (force close) exits immediately even at t+0.01s
        let mut seq_force = CloseSequence::new();
        assert!(!seq_force.begin_close(2.0, false, false));
        assert!(seq_force.begin_close(2.01, false, false));
        assert!(seq_force.update(2.01).should_close_now);

        // 4. Failsafe timeout (>= 0.22s) always lets window exit cleanly
        let mut seq_timeout = CloseSequence::new();
        assert!(!seq_timeout.begin_close(5.0, true, false));
        let forced = seq_timeout.update(5.0 + MOTION_CLOSE_FAILSAFE_TIMEOUT_SECS);
        assert!(forced.should_close_now);

        // 5. Sound helper with enabled=false is safe no-op
        play_chunk_nav_sound(false);
    }

    #[test]
    fn test_pop_nav_wav_and_rate_limit() {
        let wav_full = build_pop_nav_wav(1.0);
        assert_eq!(&wav_full[0..4], b"RIFF");
        assert_eq!(&wav_full[8..12], b"WAVE");
        let sr = u32::from_le_bytes(wav_full[24..28].try_into().unwrap());
        assert_eq!(sr, 48_000);
        // Zero clipping: peak <= 0.55 * i16::MAX + 2
        let max_sample = wav_full[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(max_sample <= 18_500 && max_sample > 1_000, "max_sample={}", max_sample);

        let wav_half = build_pop_nav_wav(0.5);
        let max_half = wav_half[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(max_half < max_sample);

        // Rate limit prevents overlapping sounds on rapid < 65 ms tab clicks
        let mut gate = None;
        let t0 = std::time::Instant::now();
        assert!(should_allow_sound_rate_limit(&mut gate, t0));
        assert!(!should_allow_sound_rate_limit(
            &mut gate,
            t0 + std::time::Duration::from_millis(20)
        ));
        assert!(should_allow_sound_rate_limit(
            &mut gate,
            t0 + std::time::Duration::from_millis(70)
        ));
    }
}
