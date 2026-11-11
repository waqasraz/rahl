//! Linux framebuffer + Freescale EPDC ("mxcfb") refresh, as found in every
//! Kobo. Writes 8-bit luminance into whatever pixel format the panel driver
//! exposes (8-bit gray, RGB565 or 32-bit) and triggers 16-level grayscale
//! refreshes. Only full-screen updates are used: the whole page changes on a
//! turn anyway and one update is cheaper than tracking dirty rectangles.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::io::AsRawFd;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::watchdog::{self, Phase};

/// How long a panel wait may take before the reader carries on without it.
const WAIT_BUDGET: Duration = Duration::from_secs(4);

const FBIOGET_VSCREENINFO: u32 = 0x4600;
const FBIOPUT_VSCREENINFO: u32 = 0x4601;
const FBIOGET_FSCREENINFO: u32 = 0x4602;

/// EPDC waveforms (i.MX5 / NTX kernels).
pub const WAVEFORM_DU: u32 = 1;
pub const WAVEFORM_GC16: u32 = 2;
pub const WAVEFORM_GC4: u32 = 3;
pub const WAVEFORM_AUTO: u32 = 257;
const UPDATE_MODE_PARTIAL: u32 = 0;
const UPDATE_MODE_FULL: u32 = 1;
const TEMP_USE_AMBIENT: i32 = 0x1000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Bitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VarInfo {
    pub xres: u32,
    pub yres: u32,
    pub xres_virtual: u32,
    pub yres_virtual: u32,
    pub xoffset: u32,
    pub yoffset: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    red: Bitfield,
    green: Bitfield,
    blue: Bitfield,
    transp: Bitfield,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    pixclock: u32,
    left_margin: u32,
    right_margin: u32,
    upper_margin: u32,
    lower_margin: u32,
    hsync_len: u32,
    vsync_len: u32,
    sync: u32,
    vmode: u32,
    pub rotate: u32,
    colorspace: u32,
    reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FixInfo {
    id: [u8; 16],
    smem_start: libc::c_ulong,
    pub smem_len: u32,
    type_: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    pub line_length: u32,
    mmio_start: libc::c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    top: u32,
    left: u32,
    width: u32,
    height: u32,
}

/// `mxcfb_update_data` as in the NTX kernels (Touch/Mini/Glo/Aura HD…):
/// the alt-buffer block starts with a `void *virt_addr`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UpdateNtx {
    region: Rect,
    waveform_mode: u32,
    update_mode: u32,
    marker: u32,
    temp: i32,
    flags: u32,
    alt_virt_addr: usize,
    alt_phys_addr: u32,
    alt_width: u32,
    alt_height: u32,
    alt_region: Rect,
}

/// Mainline i.MX5 variant without `virt_addr`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UpdateV1 {
    region: Rect,
    waveform_mode: u32,
    update_mode: u32,
    marker: u32,
    temp: i32,
    flags: u32,
    alt_phys_addr: u32,
    alt_width: u32,
    alt_height: u32,
    alt_region: Rect,
}

const fn iow(ty: u8, nr: u8, size: usize) -> u32 {
    (1 << 30) | ((size as u32) << 16) | ((ty as u32) << 8) | nr as u32
}
const MXCFB_SEND_UPDATE_NTX: u32 = iow(b'F', 0x2E, core::mem::size_of::<UpdateNtx>());
const MXCFB_SEND_UPDATE_V1: u32 = iow(b'F', 0x2E, core::mem::size_of::<UpdateV1>());
const MXCFB_WAIT_FOR_UPDATE_COMPLETE: u32 = iow(b'F', 0x2F, 4);

unsafe fn ioctl<T>(fd: i32, req: u32, arg: *mut T) -> io::Result<()> {
    if libc::ioctl(fd, req as _, arg) < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    /// Framebuffer is already portrait: rows map 1:1.
    None,
    /// Portrait content rotated 90° clockwise into a landscape framebuffer.
    Cw,
    /// …counter-clockwise.
    Ccw,
}

pub struct Framebuffer {
    file: File,
    mem: *mut u8,
    len: usize,
    pub var: VarInfo,
    pub fix: FixInfo,
    /// Logical portrait size the app renders at.
    pub width: usize,
    pub height: usize,
    pub rotation: Rotation,
    marker: u32,
    pending: Option<u32>,
    ntx: bool,
    lut16: [u16; 256],
    warning: Option<String>,
    /// When the last update finished (or the panel was opened).
    last_done: Instant,
    /// How long after an update the system may not suspend yet: the Glo
    /// HD's e-ink PMIC (TPS65185) refuses suspend until VEE has settled,
    /// 800 ticks (8 s) after the panel powers down (Kobo's lk_tps65185.c,
    /// `dwEP3V3_Off_Ticks` for 1448×1072 panels). Zero elsewhere.
    pub power_settle: Duration,
}

impl Framebuffer {
    /// `rotate`: "auto" tries driver rotations 3 and 1 for a portrait
    /// framebuffer and falls back to software rotation; "0".."3" force that
    /// driver rotation; "cw" / "ccw" force software rotation; "none" trusts
    /// the driver's orientation.
    pub fn open(path: &str, rotate: &str) -> io::Result<Self> {
        let _phase = watchdog::enter(Phase::Open, 0);
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let fd = file.as_raw_fd();
        let mut var = VarInfo::default();
        let mut fix: FixInfo = unsafe { core::mem::zeroed() };
        unsafe {
            ioctl(fd, FBIOGET_VSCREENINFO, &mut var)?;
            ioctl(fd, FBIOGET_FSCREENINFO, &mut fix)?;
        }
        let landscape = var.xres > var.yres;
        let mut rotation = Rotation::None;
        let forced: Option<u32> = rotate.parse().ok().filter(|r| *r <= 3);
        if (landscape && rotate == "auto") || forced.is_some() {
            // Ask the driver for a portrait orientation; restore the original
            // mode if nothing works so we never leave it in a wrong state.
            let original = var;
            let candidates: Vec<u32> = forced.map(|r| vec![r]).unwrap_or_else(|| vec![3, 1]);
            let mut ok = false;
            for r in candidates {
                let mut v = var;
                v.rotate = r;
                if unsafe { ioctl(fd, FBIOPUT_VSCREENINFO, &mut v) }.is_ok() {
                    let mut got = VarInfo::default();
                    if unsafe { ioctl(fd, FBIOGET_VSCREENINFO, &mut got) }.is_ok() && (got.xres < got.yres || forced.is_some()) {
                        var = got;
                        unsafe { ioctl(fd, FBIOGET_FSCREENINFO, &mut fix)? };
                        ok = true;
                        break;
                    }
                }
            }
            if !ok {
                let mut v = original;
                let _ = unsafe { ioctl(fd, FBIOPUT_VSCREENINFO, &mut v) };
                var = original;
            }
            if var.xres > var.yres {
                rotation = Rotation::Cw;
            }
        } else if rotate == "cw" {
            rotation = Rotation::Cw;
        } else if rotate == "ccw" {
            rotation = Rotation::Ccw;
        }
        let (width, height) = match rotation {
            Rotation::None => (var.xres as usize, var.yres as usize),
            _ => (var.yres as usize, var.xres as usize),
        };
        let len = fix.smem_len as usize;
        let mem = unsafe { libc::mmap(core::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0) };
        if mem == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mut lut16 = [0u16; 256];
        for (i, v) in lut16.iter_mut().enumerate() {
            let g = i as u16;
            *v = ((g >> 3) << 11) | ((g >> 2) << 5) | (g >> 3);
        }
        Ok(Framebuffer {
            file,
            mem: mem as *mut u8,
            len,
            var,
            fix,
            width,
            height,
            rotation,
            marker: 0,
            pending: None,
            ntx: true,
            lut16,
            warning: None,
            last_done: Instant::now(),
            power_settle: Duration::ZERO,
        })
    }

    pub fn describe(&self) -> String {
        format!(
            "fb {}x{} virt {}x{} {}bpp rotate={} stride={} smem={} -> logical {}x{} rotation {:?}",
            self.var.xres,
            self.var.yres,
            self.var.xres_virtual,
            self.var.yres_virtual,
            self.var.bits_per_pixel,
            self.var.rotate,
            self.fix.line_length,
            self.fix.smem_len,
            self.width,
            self.height,
            self.rotation
        )
    }

    #[inline]
    unsafe fn put(&self, fx: usize, fy: usize, lum: u8) {
        let stride = self.fix.line_length as usize;
        match self.var.bits_per_pixel {
            8 => *self.mem.add(fy * stride + fx) = lum,
            16 => *(self.mem.add(fy * stride + fx * 2) as *mut u16) = self.lut16[lum as usize],
            32 => *(self.mem.add(fy * stride + fx * 4) as *mut u32) = u32::from_le_bytes([lum, lum, lum, 0xFF]),
            24 => {
                let p = self.mem.add(fy * stride + fx * 3);
                *p = lum;
                *p.add(1) = lum;
                *p.add(2) = lum;
            }
            _ => {}
        }
    }

    /// Copy a `width × height` luminance buffer (0 = black) into the panel.
    /// Waits for the in-flight update first so the EPDC never snapshots a
    /// half-written frame.
    pub fn blit(&mut self, lum: &[u8]) {
        self.wait_previous();
        let (w, h) = (self.width, self.height);
        if lum.len() < w * h {
            return;
        }
        let stride = self.fix.line_length as usize;
        let needed = match self.rotation {
            Rotation::None => h * stride,
            _ => w * stride,
        };
        if needed > self.len {
            return;
        }
        unsafe {
            match (self.rotation, self.var.bits_per_pixel) {
                (Rotation::None, 8) => {
                    for y in 0..h {
                        core::ptr::copy_nonoverlapping(lum.as_ptr().add(y * w), self.mem.add(y * stride), w);
                    }
                }
                (Rotation::None, 16) => {
                    for y in 0..h {
                        let row = self.mem.add(y * stride) as *mut u16;
                        let src = &lum[y * w..y * w + w];
                        for (x, &l) in src.iter().enumerate() {
                            *row.add(x) = self.lut16[l as usize];
                        }
                    }
                }
                (Rotation::None, _) => {
                    for y in 0..h {
                        for x in 0..w {
                            self.put(x, y, lum[y * w + x]);
                        }
                    }
                }
                (Rotation::Cw, _) => {
                    // Logical top-left → framebuffer top-right.
                    let fw = self.var.xres as usize;
                    for y in 0..h {
                        let fx = fw - 1 - y;
                        for x in 0..w {
                            self.put(fx, x, lum[y * w + x]);
                        }
                    }
                }
                (Rotation::Ccw, _) => {
                    let fh = self.var.yres as usize;
                    for y in 0..h {
                        for x in 0..w {
                            self.put(y, fh - 1 - x, lum[y * w + x]);
                        }
                    }
                }
            }
        }
    }

    /// Wait for the previous update to finish (collisions make the EPDC
    /// serialize anyway, but waiting first keeps the queue short).
    ///
    /// The wait ioctl is done on a helper thread and given `WAIT_BUDGET`:
    /// a GC16 update takes well under a second, the driver's own timeout
    /// is 5 s, and a controller that never answers (panel power fault,
    /// aborted suspend) must not freeze the reader. A wait that gives up
    /// or fails is reported through [`take_warning`](Self::take_warning).
    pub fn wait_previous(&mut self) {
        let Some(m) = self.pending.take() else { return };
        // However the wait ends, the update is as good as over from here.
        let _done = Done(&mut self.last_done);
        let _phase = watchdog::enter(Phase::PanelWait, m);
        let fd = self.file.as_raw_fd();
        let t = Instant::now();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().stack_size(32 * 1024).spawn(move || {
            let mut mm = m;
            let r = unsafe { ioctl(fd, MXCFB_WAIT_FOR_UPDATE_COMPLETE, &mut mm) };
            let _ = tx.send(r);
        });
        let result = match spawned {
            Ok(_) => match rx.recv_timeout(WAIT_BUDGET) {
                Ok(r) => r,
                Err(_) => {
                    self.warning = Some(format!("panel update {m} not finished after {:.1} s; carrying on", t.elapsed().as_secs_f64()));
                    return;
                }
            },
            // No thread (out of resources): wait inline as before.
            Err(_) => {
                let mut mm = m;
                unsafe { ioctl(fd, MXCFB_WAIT_FOR_UPDATE_COMPLETE, &mut mm) }
            }
        };
        if let Err(e) = result {
            self.warning = Some(format!("panel wait for update {m} failed after {:.1} s: {e}", t.elapsed().as_secs_f64()));
        }
    }

    /// How much longer the system must stay up before it may suspend:
    /// [`power_settle`](Self::power_settle) from the end of the last update
    /// (waited for first).
    pub fn until_settled(&mut self) -> Duration {
        self.wait_previous();
        self.power_settle.saturating_sub(self.last_done.elapsed())
    }

    /// The last wait that gave up or failed, once.
    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    /// Refresh the whole panel. `full` flashes (clears ghosting).
    pub fn refresh(&mut self, full: bool, waveform: u32) -> io::Result<()> {
        let region = Rect { top: 0, left: 0, width: self.var.xres, height: self.var.yres };
        self.refresh_region(region, full, waveform)
    }

    /// Refresh only the logical (portrait) rectangle `x, y, w, h`, mapped
    /// onto the framebuffer the way `blit` maps pixels.
    pub fn refresh_rect(&mut self, x: usize, y: usize, w: usize, h: usize, full: bool, waveform: u32) -> io::Result<()> {
        let (x, y) = (x.min(self.width), y.min(self.height));
        let (w, h) = (w.min(self.width - x), h.min(self.height - y));
        let region = match self.rotation {
            Rotation::None => Rect { left: x as u32, top: y as u32, width: w as u32, height: h as u32 },
            // Logical (x, y) → framebuffer (xres-1-y, x).
            Rotation::Cw => Rect { left: self.var.xres - (y + h) as u32, top: x as u32, width: h as u32, height: w as u32 },
            // Logical (x, y) → framebuffer (y, yres-1-x).
            Rotation::Ccw => Rect { left: y as u32, top: self.var.yres - (x + w) as u32, width: h as u32, height: w as u32 },
        };
        self.refresh_region(region, full, waveform)
    }

    fn refresh_region(&mut self, region: Rect, full: bool, waveform: u32) -> io::Result<()> {
        self.wait_previous();
        let _phase = watchdog::enter(Phase::PanelUpdate, self.marker.wrapping_add(1).max(1));
        self.marker = self.marker.wrapping_add(1).max(1);
        let fd = self.file.as_raw_fd();
        let mode = if full { UPDATE_MODE_FULL } else { UPDATE_MODE_PARTIAL };
        let mut v1 = UpdateV1 { region, waveform_mode: waveform, update_mode: mode, marker: self.marker, temp: TEMP_USE_AMBIENT, flags: 0, ..Default::default() };
        if self.ntx {
            let mut u = UpdateNtx { region, waveform_mode: waveform, update_mode: mode, marker: self.marker, temp: TEMP_USE_AMBIENT, flags: 0, ..Default::default() };
            match unsafe { ioctl(fd, MXCFB_SEND_UPDATE_NTX, &mut u) } {
                Ok(()) => {
                    self.pending = Some(self.marker);
                    return Ok(());
                }
                // An unknown request number is ENOTTY on most drivers but
                // EINVAL on Freescale's EPDC driver, and EINVAL is also what a
                // bad argument gets. So try the mainline layout, but only
                // switch to it for good if it actually works; otherwise report
                // the original error and keep the NTX layout.
                Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL) | Some(libc::ENOTTY)) => {
                    if unsafe { ioctl(fd, MXCFB_SEND_UPDATE_V1, &mut v1) }.is_ok() {
                        self.ntx = false;
                        self.pending = Some(self.marker);
                        return Ok(());
                    }
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
        }
        unsafe { ioctl(fd, MXCFB_SEND_UPDATE_V1, &mut v1)? };
        self.pending = Some(self.marker);
        Ok(())
    }
}

/// Stamps the end of a wait for an update when dropped.
struct Done<'a>(&'a mut Instant);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        *self.0 = Instant::now();
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        self.wait_previous();
        unsafe {
            libc::munmap(self.mem as *mut libc::c_void, self.len);
        }
    }
}
