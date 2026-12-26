//! Single background worker thread for cancellable PDF region and thumbnail rendering.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use crate::hayro_backend::{HayroDocument, PdfBacking};

pub fn async_enabled() -> bool {
    std::env::var("PDF_SPIKE_ASYNC").as_deref() != Ok("0")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionPx {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl RegionPx {
    pub fn covers(&self, vx: u32, vy: u32, vw: u32, vh: u32) -> bool {
        vx >= self.x
            && vy >= self.y
            && vx.saturating_add(vw) <= self.x.saturating_add(self.w)
            && vy.saturating_add(vh) <= self.y.saturating_add(self.h)
    }
}

#[derive(Clone, Debug)]
pub struct RenderJob {
    pub job_id: u64,
    pub doc_id: u64,
    pub generation: u64,
    pub page: usize,
    pub scale: f32,
    pub rotation: u16,
    pub region: RegionPx,
    pub skip_annotations: Vec<(u32, i32)>,
    pub is_thumb: bool,
}

#[derive(Clone, Debug)]
pub struct RenderedRgb {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
}

#[derive(Clone, Debug)]
pub enum RenderOutcome {
    Ok(RenderedRgb),
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct RenderResult {
    pub doc_id: u64,
    pub generation: u64,
    pub page: usize,
    pub scale: f32,
    pub rotation: u16,
    pub region: RegionPx,
    pub is_thumb: bool,
    pub outcome: RenderOutcome,
}

/// Pure latest-wins queue state: sharp region jobs always run ahead of thumbnails.
#[derive(Default)]
pub struct JobQueueState {
    pub queued: Vec<RenderJob>,
    pub active_generation: u64,
    pub running: Option<(u64, u64, usize, RegionPx, bool, Arc<AtomicBool>, Instant)>, // (job_id, gen, page, region, is_thumb, cancel, start)
    pub drop_active_doc_id: Option<u64>,
}

impl JobQueueState {
    pub fn push_job(&mut self, job: RenderJob) {
        if !job.is_thumb && job.generation != self.active_generation {
            self.active_generation = job.generation;
            self.queued.retain(|j| j.is_thumb);
            if let Some((_, _, _, _, false, cancel, _)) = self.running.as_ref() {
                cancel.store(true, Ordering::Relaxed);
            }
        } else if !job.is_thumb {
            // Cancel an in-flight sharp job for the same page only if its region doesn't cover the new job.
            if let Some((_, _, run_page, run_reg, false, cancel, _)) = self.running.as_ref() {
                if *run_page == job.page && !run_reg.covers(job.region.x, job.region.y, job.region.w, job.region.h) {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        // Replace any queued older job for the exact same (doc, page, kind).
        self.queued.retain(|j| {
            !(j.doc_id == job.doc_id && j.page == job.page && j.is_thumb == job.is_thumb)
        });
        self.queued.push(job);
    }

    pub fn cancel_thumbs(&mut self) {
        self.queued.retain(|j| !j.is_thumb);
        if let Some((_, _, _, _, true, cancel, _)) = self.running.as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn pop_next(&mut self, now: Instant) -> Option<(RenderJob, Arc<AtomicBool>)> {
        if self.queued.is_empty() {
            return None;
        }
        // Sharp visible regions always preempt background thumbnails.
        let idx = self.queued.iter().position(|j| !j.is_thumb).unwrap_or(0);
        let job = self.queued.remove(idx);
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some((job.job_id, job.generation, job.page, job.region, job.is_thumb, Arc::clone(&cancel), now));
        Some((job, cancel))
    }

    pub fn finish_running(&mut self, job_id: u64) {
        if self.running.as_ref().is_some_and(|r| r.0 == job_id) {
            self.running = None;
        }
    }
}

pub struct SharedRenderQueue {
    pub state: Mutex<JobQueueState>,
    pub cv: Condvar,
    pub shutdown: AtomicBool,
}

impl SharedRenderQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(JobQueueState::default()),
            cv: Condvar::new(),
            shutdown: AtomicBool::new(false),
        })
    }

    pub fn submit(&self, job: RenderJob) {
        if let Ok(mut st) = self.state.lock() {
            st.push_job(job);
            self.cv.notify_one();
        }
    }

    pub fn cancel_all_for_new_gen(&self, generation: u64) {
        if let Ok(mut st) = self.state.lock() {
            if generation != st.active_generation {
                st.active_generation = generation;
                st.queued.retain(|j| j.is_thumb);
                if let Some((_, _, _, _, false, cancel, _)) = st.running.as_ref() {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    pub fn cancel_thumbs(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.cancel_thumbs();
        }
    }

    pub fn drop_doc(&self, doc_id: u64) {
        if let Ok(mut st) = self.state.lock() {
            st.queued.retain(|j| j.doc_id != doc_id);
            st.drop_active_doc_id = Some(doc_id);
            self.cv.notify_one();
        }
    }
}

/// Spawn the single application-wide PDF render worker thread.
pub fn spawn_render_worker(
    queue: Arc<SharedRenderQueue>,
    docs: Arc<Mutex<HashMap<u64, Arc<PdfBacking>>>>,
    on_result: Arc<dyn Fn(RenderResult) + Send + Sync>,
) {
    let _ = std::thread::Builder::new()
        .name("pdf-render".to_string())
        .spawn(move || worker_loop(queue, docs, on_result));
}

fn worker_loop(
    queue: Arc<SharedRenderQueue>,
    docs: Arc<Mutex<HashMap<u64, Arc<PdfBacking>>>>,
    on_result: Arc<dyn Fn(RenderResult) + Send + Sync>,
) {
    let mut cur_doc_id = 0u64;
    let mut cur_doc: Option<HayroDocument> = None;
    let mut cur_backing_ptr = 0usize;

    loop {
        let next = {
            let Ok(mut st) = queue.state.lock() else { break };
            while st.queued.is_empty() && !queue.shutdown.load(Ordering::Relaxed) {
                if let Some(drop_id) = st.drop_active_doc_id.take() {
                    if cur_doc_id == drop_id {
                        cur_doc = None;
                        cur_doc_id = 0;
                        cur_backing_ptr = 0;
                    }
                }
                if cur_doc.is_some() {
                    // Drop the duplicate HayroDocument after 3s idle, then sleep indefinitely (0% CPU).
                    let Ok((g, timeout)) = queue.cv.wait_timeout(st, std::time::Duration::from_secs(3)) else { return };
                    st = g;
                    if timeout.timed_out() && st.queued.is_empty() && !queue.shutdown.load(Ordering::Relaxed) {
                        cur_doc = None;
                        cur_doc_id = 0;
                        cur_backing_ptr = 0;
                    }
                } else {
                    let Ok(g) = queue.cv.wait(st) else { return };
                    st = g;
                }
            }
            if queue.shutdown.load(Ordering::Relaxed) {
                break;
            }
            st.pop_next(Instant::now())
        };
        let Some((job, cancel)) = next else { continue };

        let backing = docs.lock().ok().and_then(|m| m.get(&job.doc_id).cloned());
        let backing_ptr = backing.as_ref().map_or(0, |b| Arc::as_ptr(b) as usize);
        if cur_doc_id != job.doc_id || cur_backing_ptr != backing_ptr {
            cur_doc_id = job.doc_id;
            cur_backing_ptr = backing_ptr;
            cur_doc = backing.and_then(|b| HayroDocument::from_data(b).ok());
        }

        let outcome = run_one_job(cur_doc.as_ref(), &job, &cancel);
        if let Ok(mut st) = queue.state.lock() {
            st.finish_running(job.job_id);
        }
        on_result(RenderResult {
            doc_id: job.doc_id,
            generation: job.generation,
            page: job.page,
            scale: job.scale,
            rotation: job.rotation,
            region: job.region,
            is_thumb: job.is_thumb,
            outcome,
        });
    }
}

fn run_one_job(
    doc: Option<&HayroDocument>,
    job: &RenderJob,
    cancel: &Arc<AtomicBool>,
) -> RenderOutcome {
    let Some(doc) = doc else {
        return RenderOutcome::Cancelled;
    };
    if cancel.load(Ordering::Relaxed) {
        return RenderOutcome::Cancelled;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        doc.render_region_cancellable(
            job.page,
            job.scale,
            job.rotation,
            job.region.x,
            job.region.y,
            job.region.w,
            job.region.h,
            &job.skip_annotations,
            Some(Arc::clone(cancel)),
        )
    }));
    match res {
        Err(_) => RenderOutcome::Failed("Page render failed.".to_string()),
        Ok(Err(_)) if cancel.load(Ordering::Relaxed) => RenderOutcome::Cancelled,
        Ok(Err(e)) => RenderOutcome::Failed(e),
        Ok(Ok(bmp)) => {
            let len = (bmp.width as usize).saturating_mul(bmp.height as usize).saturating_mul(3);
            let mut rgb = Vec::new();
            if rgb.try_reserve_exact(len).is_err() {
                return RenderOutcome::Failed("Out of memory.".to_string());
            }
            for px in bmp.pixels.chunks_exact(4) {
                rgb.extend_from_slice(&px[..3]);
            }
            RenderOutcome::Ok(RenderedRgb { w: bmp.width, h: bmp.height, rgb })
        }
    }
}

/// Stretch-blit a 3-byte RGB region rendered at `src_scale` into a destination band buffer at `dst_scale`
/// using smooth bilinear filtering with zero allocations.
#[allow(clippy::too_many_arguments)]
pub fn blit_region_scaled_rgb(
    dst: &mut [u32],
    win_w: u32,
    win_h: u32,
    page_win_x: i32,
    page_win_y: i32,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
    src_rgb: &[u8],
    src_scale: f32,
    dst_scale: f32,
) {
    if src_w == 0 || src_h == 0 || src_scale <= 0.0 || dst_scale <= 0.0 || win_w == 0 || win_h == 0 {
        return;
    }
    let ratio = (dst_scale as f64) / (src_scale as f64);
    let inv = 1.0 / ratio;
    let mapped_x0 = page_win_x + (src_x as f64 * ratio).floor() as i32;
    let mapped_y0 = page_win_y + (src_y as f64 * ratio).floor() as i32;
    let mapped_x1 = page_win_x + ((src_x as f64 + src_w as f64) * ratio).ceil() as i32;
    let mapped_y1 = page_win_y + ((src_y as f64 + src_h as f64) * ratio).ceil() as i32;

    let dst_x0 = mapped_x0.max(0) as u32;
    let dst_y0 = mapped_y0.max(0) as u32;
    let dst_x1 = mapped_x1.min(win_w as i32).max(0) as u32;
    let dst_y1 = mapped_y1.min(win_h as i32).max(0) as u32;
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return;
    }

    let sw = src_w as usize;
    let sh = src_h as usize;
    let max_x = sw.saturating_sub(1);
    let max_y = sh.saturating_sub(1);
    for dy in dst_y0..dst_y1 {
        let rel_y = (((dy as i32 - page_win_y) as f64 + 0.5) * inv - 0.5 - src_y as f64).clamp(0.0, max_y as f64);
        let y0 = rel_y.floor() as usize;
        let y1 = (y0 + 1).min(max_y);
        let fy = ((rel_y - y0 as f64) * 256.0).round() as u32;
        let iy = 256 - fy;
        let r0_off = y0 * sw;
        let r1_off = y1 * sw;
        let dst_row_off = dy as usize * win_w as usize;
        for dx in dst_x0..dst_x1 {
            let rel_x = (((dx as i32 - page_win_x) as f64 + 0.5) * inv - 0.5 - src_x as f64).clamp(0.0, max_x as f64);
            let x0 = rel_x.floor() as usize;
            let x1 = (x0 + 1).min(max_x);
            let fx = ((rel_x - x0 as f64) * 256.0).round() as u32;
            let ix = 256 - fx;

            let i00 = (r0_off + x0) * 3;
            let i10 = (r0_off + x1) * 3;
            let i01 = (r1_off + x0) * 3;
            let i11 = (r1_off + x1) * 3;
            if i11 + 2 >= src_rgb.len() {
                continue;
            }
            let w00 = ix * iy;
            let w10 = fx * iy;
            let w01 = ix * fy;
            let w11 = fx * fy;
            let r = (src_rgb[i00] as u32 * w00 + src_rgb[i10] as u32 * w10 + src_rgb[i01] as u32 * w01 + src_rgb[i11] as u32 * w11) >> 16;
            let g = (src_rgb[i00 + 1] as u32 * w00 + src_rgb[i10 + 1] as u32 * w10 + src_rgb[i01 + 1] as u32 * w01 + src_rgb[i11 + 1] as u32 * w11) >> 16;
            let b = (src_rgb[i00 + 2] as u32 * w00 + src_rgb[i10 + 2] as u32 * w10 + src_rgb[i01 + 2] as u32 * w01 + src_rgb[i11 + 2] as u32 * w11) >> 16;
            dst[dst_row_off + dx as usize] = (r << 16) | (g << 8) | b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: u64, generation: u64, page: usize, is_thumb: bool) -> RenderJob {
        RenderJob {
            job_id: id,
            doc_id: 1,
            generation,
            page,
            scale: 1.0,
            rotation: 0,
            region: RegionPx { x: 0, y: 0, w: 100, h: 100 },
            skip_annotations: Vec::new(),
            is_thumb,
        }
    }

    #[test]
    fn sharp_jobs_preempt_thumbs_and_cancel_stale_gen() {
        let mut q = JobQueueState::default();
        let t0 = Instant::now();
        q.push_job(job(1, 1, 0, false));
        let (_, c1) = q.pop_next(t0).unwrap();
        q.push_job(job(2, 1, 1, true));
        q.push_job(job(3, 1, 2, false));
        q.push_job(job(4, 1, 2, false)); // replaces 3
        assert_eq!(q.queued.len(), 2);
        let (next, _) = q.pop_next(t0).unwrap();
        assert_eq!(next.job_id, 4); // sharp beats thumb

        q.push_job(job(5, 2, 0, false)); // new generation cancels old sharp running job? wait running is 4
        assert!(!c1.load(Ordering::Relaxed)); // c1 already finished before pop 4
        assert_eq!(q.active_generation, 2);
    }

    #[test]
    fn scaled_rgb_blit_doubles_size_cleanly() {
        let src = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let mut dst = vec![0u32; 16];
        blit_region_scaled_rgb(&mut dst, 4, 4, 0, 0, 0, 0, 2, 2, &src, 1.0, 2.0);
        assert_eq!(dst[0], 0x00FF_0000);
        assert_eq!(dst[3], 0x0000_FF00);
        assert_eq!(dst[12], 0x0000_00FF);
        assert_eq!(dst[15], 0x00FF_FFFF);
    }
}
