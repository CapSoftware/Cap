mod audio;
mod direct;
mod encoder;
mod key;
mod mux;
mod plan;
mod render;
#[cfg(test)]
mod tests;

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use cap_rendering::ProjectUniforms;
use tracing::{info, warn};

use self::{
    audio::encode_audio_detached_to_cache,
    direct::{DirectMuxParams, direct_mux_and_tee},
    mux::{OwnedPureMuxInput, run_pure_mux},
    plan::{
        CacheRoom, build_plan_from_base, check_parameter_sets_match, missing_runs,
        resolve_hit_parameter_sets, try_plan_fast_without_gpu, verify_hit_segments,
    },
    render::{MissingRunParams, render_and_encode_missing_run},
};
use super::{
    ExportNv12Mode, ExporterBase, Mp4ExportSettings, Mp4ExporterBase, TemporaryExportOutput,
    turbo::{self, STOPPED},
};
use crate::{PreparedMp4Metadata, segment_cache::SegmentCache};

#[derive(Clone)]
pub struct CachedExportOptions {
    pub cache: SegmentCache,
    pub turbo: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrepareProgress {
    pub ready_frames: u32,
    pub total_frames: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrepareOutcome {
    Ready,
    Stopped,
    Incomplete,
    Unsupported,
}

pub(super) struct MonotonicProgress<F> {
    inner: Mutex<(Option<u32>, bool, F)>,
    total_frames: u32,
}

impl<F: FnMut(u32) -> bool> MonotonicProgress<F> {
    fn new(total_frames: u32, callback: F) -> Self {
        Self {
            inner: Mutex::new((None, false, callback)),
            total_frames,
        }
    }

    pub(super) fn report(&self, frame: u32) -> bool {
        if self.total_frames == 0 {
            return true;
        }
        let clamped = frame.min(self.total_frames - 1);
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.1 {
            return false;
        }
        if let Some(last) = guard.0
            && clamped <= last
        {
            return true;
        }
        guard.0 = Some(clamped);
        let keep = (guard.2)(clamped);
        if !keep {
            guard.1 = true;
        }
        keep
    }

    pub(super) fn finish(&self) -> bool {
        if self.total_frames == 0 {
            return true;
        }
        self.report(self.total_frames - 1)
    }

    pub(super) fn was_cancelled(&self) -> bool {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).1
    }
}

pub(super) enum CachedExportError {
    Cancelled,
    Full,
    Unsupported,
    Fallback(String),
    Fatal(String),
}

pub(super) fn is_cancelled(stop: &AtomicBool, user: Option<&Arc<AtomicBool>>) -> bool {
    stop.load(Ordering::Relaxed) || user.is_some_and(|u| u.load(Ordering::Relaxed))
}

pub(super) fn pin_plan_keys(
    cache: &SegmentCache,
    plan: &plan::ExportCachePlan,
) -> crate::segment_cache::PinGuard {
    cache.pin(
        plan.segments
            .iter()
            .map(|s| s.key)
            .chain(std::iter::once(plan.audio_key)),
    )
}

impl Mp4ExportSettings {
    /// Rules out the hardware encoders of Windows and Linux before any media is opened.
    pub fn can_prepare_segments(self, turbo: bool) -> bool {
        let size = (self.resolution_base.x, self.resolution_base.y);
        cfg!(target_os = "macos")
            || encoder::CacheEncoderMode::resolve(self, size, false, turbo).is_some()
    }

    pub async fn prepare_segments(
        self,
        base: Mp4ExporterBase,
        options: CachedExportOptions,
        mut on_progress: impl FnMut(PrepareProgress) -> bool + Send + 'static,
    ) -> Result<PrepareOutcome, String> {
        let mut base = base.0;
        if base.sample_windows.is_some() || base.sample_timing.is_some() {
            return Ok(PrepareOutcome::Unsupported);
        }

        let user_cancellation = base.user_cancellation.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cache = options.cache.scoped_to(&base.project_path);
        let plan = build_plan_from_base(self, &base, options.turbo);
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Ok(PrepareOutcome::Stopped);
        }
        let Some(plan) = plan? else {
            return Ok(PrepareOutcome::Unsupported);
        };

        let _pin = pin_plan_keys(&cache, &plan);

        let (mut metas, mut loaded) =
            verify_hit_segments(&cache, &plan, user_cancellation.as_deref());
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Ok(PrepareOutcome::Stopped);
        }
        let reference = resolve_hit_parameter_sets(&cache, &plan, &mut metas, &mut loaded);
        drop(loaded);

        let hits: Vec<bool> = metas.iter().map(Option::is_some).collect();
        let initial_ready: u32 = plan
            .segments
            .iter()
            .zip(&hits)
            .filter(|&(_, hit)| *hit)
            .map(|(seg, _)| seg.frame_count())
            .sum();
        let total_frames = plan.total_frames;

        if !on_progress(PrepareProgress {
            ready_frames: initial_ready,
            total_frames,
        }) {
            return Ok(PrepareOutcome::Stopped);
        }

        let room = Arc::new(CacheRoom::for_preparation(&cache, &plan, &hits));
        if initial_ready < total_frames && room.is_full() {
            return Ok(PrepareOutcome::Incomplete);
        }

        let runs = missing_runs(&hits);
        let ready_counter = Arc::new(AtomicU32::new(initial_ready));
        let progress_cb = Arc::new(Mutex::new(on_progress));
        let mut ref_first = reference.map(|(_, first)| first);

        for run in runs {
            if is_cancelled(&stop, user_cancellation.as_ref()) {
                return Ok(PrepareOutcome::Stopped);
            }
            let ready_counter_clone = Arc::clone(&ready_counter);
            let progress_cb_clone = Arc::clone(&progress_cb);
            let result = Box::pin(render_and_encode_missing_run(
                MissingRunParams {
                    settings: self,
                    base: &mut base,
                    plan: &plan,
                    run_segs: run,
                    cache: &cache,
                    reference_first_packet: ref_first.clone(),
                    committed_frames: Some(Arc::clone(&ready_counter)),
                    room: Arc::clone(&room),
                    stop: stop.clone(),
                    user_cancellation: user_cancellation.clone(),
                },
                move || {
                    let ready = ready_counter_clone
                        .load(Ordering::Relaxed)
                        .min(total_frames);
                    (progress_cb_clone
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner))(
                        PrepareProgress {
                            ready_frames: ready,
                            total_frames,
                        },
                    )
                },
            ))
            .await;

            match result {
                Ok((completed, mismatch)) => {
                    if ref_first.is_none()
                        && let Some((_, meta)) = completed.first()
                    {
                        ref_first = Some(meta.first_packet.clone());
                    }
                    if mismatch {
                        return Ok(PrepareOutcome::Unsupported);
                    }
                }
                Err(CachedExportError::Cancelled) => return Ok(PrepareOutcome::Stopped),
                Err(CachedExportError::Full) => return Ok(PrepareOutcome::Incomplete),
                Err(CachedExportError::Unsupported) => return Ok(PrepareOutcome::Unsupported),
                Err(CachedExportError::Fallback(err) | CachedExportError::Fatal(err)) => {
                    warn!(%err, "Segment preparation failed");
                    return Err(err);
                }
            }
        }

        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Ok(PrepareOutcome::Stopped);
        }

        if !cache.has_valid_audio_track(&plan.audio_key) {
            match Box::pin(encode_audio_detached_to_cache(
                &mut base,
                &plan,
                self.fps,
                &cache,
                Arc::clone(&room),
                stop.clone(),
                user_cancellation.clone(),
            ))
            .await
            {
                Ok(_) if cache.has_valid_audio_track(&plan.audio_key) => {}
                Ok(_) | Err(CachedExportError::Full | CachedExportError::Unsupported) => {
                    return Ok(PrepareOutcome::Incomplete);
                }
                Err(CachedExportError::Cancelled) => return Ok(PrepareOutcome::Stopped),
                Err(CachedExportError::Fallback(err) | CachedExportError::Fatal(err)) => {
                    warn!(%err, "Audio preparation failed");
                    return Err(err);
                }
            }
        }

        if !(progress_cb.lock().unwrap_or_else(PoisonError::into_inner))(PrepareProgress {
            ready_frames: total_frames,
            total_frames,
        }) {
            return Ok(PrepareOutcome::Stopped);
        }

        Ok(PrepareOutcome::Ready)
    }

    pub async fn export_prepared_cached(
        self,
        base: Mp4ExporterBase,
        options: CachedExportOptions,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let _export_activity = cap_rendering::ExportActivity::begin();
        let mut base = base.0;
        let total_frames = base.total_frames(self.fps);
        let progress = Arc::new(MonotonicProgress::new(total_frames, on_progress));

        if base.sample_windows.is_some() || base.sample_timing.is_some() {
            return Box::pin(self.fallback_after_cached(base, options.turbo, progress)).await;
        }

        let streaming_cancellation = base.audio_cancellation.as_ref().map(|c| c.user.clone());

        base.stage_mp4_output()?;

        match Box::pin(self.export_prepared_cached_inner(&mut base, &options, progress.clone()))
            .await
        {
            Ok(path) => base.finish_mp4_output(path),
            Err(CachedExportError::Cancelled) => Err(STOPPED.to_string()),
            Err(CachedExportError::Fatal(err)) => Err(err),
            Err(CachedExportError::Full | CachedExportError::Unsupported) => {
                Box::pin(self.fallback_after_cached(base, options.turbo, progress)).await
            }
            Err(CachedExportError::Fallback(err)) => {
                warn!(%err, "Cached MP4 export failed, falling back to standard pipeline");
                if progress.was_cancelled()
                    || base
                        .user_cancellation
                        .as_ref()
                        .is_some_and(|u| u.load(Ordering::Relaxed))
                {
                    return Err(STOPPED.to_string());
                }
                Box::pin(base.reopen_streaming(streaming_cancellation)).await?;
                Box::pin(self.fallback_after_cached(base, options.turbo, progress)).await
            }
        }
    }

    async fn fallback_after_cached<F: FnMut(u32) -> bool + Send + 'static>(
        self,
        base: ExporterBase,
        turbo: bool,
        progress: Arc<MonotonicProgress<F>>,
    ) -> Result<PathBuf, String> {
        let forward_progress = move |frame| progress.report(frame);
        if turbo && base.reserved_encoder_path.is_none() {
            Box::pin(self.export_prepared_turbo(
                Mp4ExporterBase(base),
                turbo::TurboOptions::default(),
                forward_progress,
            ))
            .await
        } else {
            let output_size = ProjectUniforms::get_output_size(
                &base.render_constants.options,
                &base.project_config,
                self.resolution_base,
            );
            Box::pin(self.export_nv12(
                base,
                output_size,
                self.fps,
                forward_progress,
                ExportNv12Mode::default(),
            ))
            .await
        }
    }

    async fn export_prepared_cached_inner<F: FnMut(u32) -> bool + Send + 'static>(
        self,
        base: &mut ExporterBase,
        options: &CachedExportOptions,
        progress: Arc<MonotonicProgress<F>>,
    ) -> Result<PathBuf, CachedExportError> {
        let user_cancellation = base.user_cancellation.clone();
        let stop = base
            .audio_cancellation
            .as_ref()
            .map(|c| c.stop.clone())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));

        let cache = options.cache.scoped_to(&base.project_path);
        let plan_start = std::time::Instant::now();
        let plan = build_plan_from_base(self, base, options.turbo);
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }
        let Some(plan) = plan.map_err(CachedExportError::Fallback)? else {
            return Err(CachedExportError::Unsupported);
        };
        let plan_ms = plan_start.elapsed().as_millis() as u64;

        let _pin = pin_plan_keys(&cache, &plan);

        let (mut metas, mut loaded) =
            verify_hit_segments(&cache, &plan, user_cancellation.as_deref());
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }
        let reference = resolve_hit_parameter_sets(&cache, &plan, &mut metas, &mut loaded);
        let cached_audio = cache.get_audio_track(&plan.audio_key);

        let hits: Vec<bool> = metas.iter().map(Option::is_some).collect();
        let hit_count = hits.iter().filter(|&&h| h).count();
        let total_segments = plan.segments.len();

        info!(
            hit_segments = hit_count,
            rendered_segments = total_segments - hit_count,
            total_segments,
            audio_hit = cached_audio.is_some(),
            turbo = options.turbo,
            plan_ms,
            "Exporting MP4 with segment cache"
        );

        let missing_frames: u32 = plan
            .segments
            .iter()
            .zip(&hits)
            .filter(|&(_, hit)| !hit)
            .map(|(segment, _)| segment.frame_count())
            .sum();
        let room = Arc::new(CacheRoom::for_export(
            &cache,
            &plan,
            &hits,
            cached_audio.as_ref(),
        ));
        let fits = room.fits();
        if options.turbo
            && base.reserved_encoder_path.is_none()
            && !(fits && turbo::one_encoder_is_faster(missing_frames, plan.total_frames))
        {
            return Err(CachedExportError::Unsupported);
        }

        let output_path = base.output_path.clone();

        if hit_count == 0 || !fits {
            Box::pin(direct_mux_and_tee(
                base,
                DirectMuxParams {
                    settings: self,
                    plan: &plan,
                    cached_audio,
                    cache: &cache,
                    room,
                    progress,
                    stop,
                    user_cancellation,
                },
            ))
            .await?;
            return Ok(output_path);
        }

        if hit_count < total_segments {
            let runs = missing_runs(&hits);
            let mut ref_first = reference.as_ref().map(|(_, first)| first.clone());
            let mut rendered_frames = 0u32;
            let mut any_mismatch = false;

            for run in runs {
                let run_progress = progress.clone();
                let total_frames = plan.total_frames;
                let shared_rendered = Arc::new(AtomicU32::new(rendered_frames));
                let shared_rendered_cb = Arc::clone(&shared_rendered);
                let (completed, mismatch) = Box::pin(render_and_encode_missing_run(
                    MissingRunParams {
                        settings: self,
                        base,
                        plan: &plan,
                        run_segs: run.clone(),
                        cache: &cache,
                        reference_first_packet: ref_first.clone(),
                        committed_frames: None,
                        room: Arc::clone(&room),
                        stop: stop.clone(),
                        user_cancellation: user_cancellation.clone(),
                    },
                    move || {
                        let done = shared_rendered_cb.fetch_add(1, Ordering::Relaxed) + 1;
                        let mapped = if missing_frames > 0 {
                            ((u64::from(done) * u64::from(total_frames.saturating_sub(1)))
                                / u64::from(missing_frames))
                            .min(u64::from(total_frames.saturating_sub(1)))
                                as u32
                        } else {
                            0
                        };
                        run_progress.report(mapped.min(total_frames.saturating_sub(2)))
                    },
                ))
                .await?;
                rendered_frames = shared_rendered.load(Ordering::Relaxed);
                for (seg_idx, meta) in completed {
                    if ref_first.is_none() {
                        ref_first = Some(meta.first_packet.clone());
                    }
                    metas[seg_idx] = Some(meta);
                }
                if mismatch {
                    any_mismatch = true;
                    break;
                }
            }

            if any_mismatch || check_parameter_sets_match(&metas).is_err() {
                warn!(
                    "Parameter sets mismatched between cached and newly rendered segments; re-rendering all segments"
                );
                for seg in &plan.segments {
                    cache.delete_video_segment(&seg.key);
                }
                let room = Arc::new(CacheRoom::for_export(
                    &cache,
                    &plan,
                    &[],
                    cached_audio.as_ref(),
                ));
                Box::pin(direct_mux_and_tee(
                    base,
                    DirectMuxParams {
                        settings: self,
                        plan: &plan,
                        cached_audio,
                        cache: &cache,
                        room,
                        progress,
                        stop,
                        user_cancellation,
                    },
                ))
                .await?;
                return Ok(output_path);
            }
        }

        let audio_track = match cached_audio {
            Some(track) => track,
            None => {
                Box::pin(encode_audio_detached_to_cache(
                    base,
                    &plan,
                    self.fps,
                    &cache,
                    room,
                    stop.clone(),
                    user_cancellation.clone(),
                ))
                .await?
            }
        };

        let extradata = metas
            .first()
            .and_then(|m| m.as_ref())
            .map(|m| m.extradata.clone())
            .unwrap_or_default();
        let encoder_output_path = base
            .staged_output
            .as_ref()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| output_path.clone());
        run_pure_mux(
            OwnedPureMuxInput {
                encoder_output_path,
                reserved_encoder_path: base
                    .reserved_encoder_path
                    .as_deref()
                    .map(std::path::Path::to_path_buf),
                project_path: base
                    .reserved_encoder_path
                    .is_none()
                    .then(|| base.project_path.clone()),
                cache,
                plan,
                fps: self.fps,
                extradata,
                loaded_segments: loaded,
                cached_audio: audio_track,
                stop,
                user_cancellation,
            },
            progress,
        )
        .await?;

        Ok(output_path)
    }

    pub async fn export_prepared_metadata_cached(
        self,
        mut prepared: PreparedMp4Metadata,
        mut options: CachedExportOptions,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let _export_activity = cap_rendering::ExportActivity::begin();
        let total_frames = prepared.total_frames(self.fps);
        let progress = Arc::new(MonotonicProgress::new(total_frames, on_progress));

        options.cache = options.cache.scoped_to(&prepared.project_path);
        let scoped_cache = options.cache.clone();
        let can_fast_path = scoped_cache.has_any_video_entries()
            && !(prepared.studio_meta.is_audio_only()
                && prepared
                    .project_config
                    .audio_visuals
                    .as_ref()
                    .is_some_and(|v| v.enabled));

        let fast_plan_start = std::time::Instant::now();
        if can_fast_path
            && let Ok(Some(fast_plan)) = try_plan_fast_without_gpu(self, &prepared, options.turbo)
        {
            let plan_ms = fast_plan_start.elapsed().as_millis() as u64;
            let _pin = pin_plan_keys(&scoped_cache, &fast_plan);

            let (mut metas, loaded) =
                verify_hit_segments(&scoped_cache, &fast_plan, prepared.cancellation.as_deref());
            let all_video_hit = metas.iter().all(Option::is_some);
            let params_ok = all_video_hit && check_parameter_sets_match(&metas).is_ok();
            let cached_audio = if params_ok {
                scoped_cache.get_audio_track(&fast_plan.audio_key)
            } else {
                None
            };

            if params_ok && let Some(audio_track) = cached_audio {
                let total_segments = fast_plan.segments.len();
                info!(
                    hit_segments = total_segments,
                    rendered_segments = 0,
                    total_segments,
                    audio_hit = true,
                    turbo = options.turbo,
                    plan_ms,
                    "Stitching a fully cached MP4 export"
                );
                if prepared.reserved_encoder_path.is_none() && prepared.staged_output.is_none() {
                    prepared.output_path.set_extension("mp4");
                    prepared.staged_output =
                        Some(TemporaryExportOutput::stage(&prepared.output_path)?);
                }
                let output_path = prepared.output_path.clone();
                let encoder_output_path = prepared
                    .staged_output
                    .as_ref()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| output_path.clone());
                let extradata = metas
                    .first_mut()
                    .and_then(Option::take)
                    .map(|m| m.extradata)
                    .unwrap_or_default();
                let mux_res = run_pure_mux(
                    OwnedPureMuxInput {
                        encoder_output_path,
                        reserved_encoder_path: prepared
                            .reserved_encoder_path
                            .as_deref()
                            .map(std::path::Path::to_path_buf),
                        project_path: prepared
                            .reserved_encoder_path
                            .is_none()
                            .then(|| prepared.project_path.clone()),
                        cache: scoped_cache.clone(),
                        plan: fast_plan,
                        fps: self.fps,
                        extradata,
                        loaded_segments: loaded,
                        cached_audio: audio_track,
                        stop: Arc::new(AtomicBool::new(false)),
                        user_cancellation: prepared.cancellation.clone(),
                    },
                    Arc::clone(&progress),
                )
                .await;

                match mux_res {
                    Ok(()) => {
                        if prepared
                            .cancellation
                            .as_ref()
                            .is_some_and(|c| c.load(Ordering::Relaxed))
                        {
                            return Err(STOPPED.to_string());
                        }
                        if let Some(staged) = prepared.staged_output.take() {
                            staged.publish(&output_path)?;
                        }
                        return Ok(output_path);
                    }
                    Err(CachedExportError::Cancelled) => return Err(STOPPED.to_string()),
                    Err(CachedExportError::Fallback(err) | CachedExportError::Fatal(err)) => {
                        warn!(%err, "Fast cached stitch failed; continuing with full cached export");
                    }
                    Err(CachedExportError::Full | CachedExportError::Unsupported) => {}
                }
            }
        }

        if prepared
            .cancellation
            .as_ref()
            .is_some_and(|cancelled| cancelled.load(Ordering::Relaxed))
        {
            return Err(STOPPED.to_string());
        }
        let base = Box::pin(prepared.finish_build_for_mp4())
            .await
            .map_err(|e| format!("Exporter build error: {e}"))?;
        let forward_progress = move |frame| progress.report(frame);
        Box::pin(self.export_prepared_cached(base, options, forward_progress)).await
    }
}
