//! Fast desktop capture through DXGI Desktop Duplication.
//!
//! GDI `BitBlt` from the screen blocks for ~6 ms per call on the composition
//! thread, so refreshing frosted glass at 60 fps with it starved the main loop
//! and video playback. DXGI duplication hands us the latest composed frame on
//! the GPU; we copy only the island rectangle into a small staging texture and
//! map that (~0.25 ms), then downsample to 34 % for the CPU blur. When the
//! desktop did not change `AcquireNextFrame` simply reports "no new frame", so
//! a static screen costs nothing and video plays back at its own frame rate.

use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// Result of one capture attempt.
pub enum Capture {
    /// A new desktop frame was downscaled into the output buffer.
    Frame,
    /// The desktop has not changed since the previous grab.
    NoChange,
    /// Duplication was lost (mode change, secure desktop, ...): recreate it.
    Lost,
}

pub struct DesktopDuplicator {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    staging_w: u32,
    staging_h: u32,
    out_left: i32,
    out_top: i32,
    out_w: u32,
    out_h: u32,
}

impl DesktopDuplicator {
    /// Create a duplicator for the output containing the physical point
    /// `(px, py)` (the primary monitor is used as a fallback).
    pub fn new_at(px: i32, py: i32) -> Option<Self> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            let mut level = D3D_FEATURE_LEVEL_11_0;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut level),
                Some(&mut ctx),
            )
            .ok()?;
            let device = device?;
            let ctx = ctx?;
            let dxgi: IDXGIDevice = device.cast().ok()?;
            let adapter = dxgi.GetAdapter().ok()?;
            let mut chosen: Option<IDXGIOutput> = None;
            let mut first: Option<IDXGIOutput> = None;
            for i in 0..8 {
                let Ok(output) = adapter.EnumOutputs(i) else {
                    break;
                };
                if first.is_none() {
                    first = Some(output.clone());
                }
                if let Ok(desc) = output.GetDesc() {
                    let r = desc.DesktopCoordinates;
                    if px >= r.left && px < r.right && py >= r.top && py < r.bottom {
                        chosen = Some(output);
                        break;
                    }
                }
            }
            let output = chosen.or(first)?;
            let desc = output.GetDesc().ok()?;
            let dc = desc.DesktopCoordinates;
            let out1: IDXGIOutput1 = output.cast().ok()?;
            let dup = out1.DuplicateOutput(&dxgi).ok()?;
            Some(Self {
                device,
                ctx,
                dup,
                staging: None,
                staging_w: 0,
                staging_h: 0,
                out_left: dc.left,
                out_top: dc.top,
                out_w: (dc.right - dc.left).max(1) as u32,
                out_h: (dc.bottom - dc.top).max(1) as u32,
            })
        }
    }

    /// Whether the physical point `(px, py)` lies on the duplicated output.
    pub fn covers(&self, px: i32, py: i32) -> bool {
        px >= self.out_left
            && px < self.out_left + self.out_w as i32
            && py >= self.out_top
            && py < self.out_top + self.out_h as i32
    }

    /// Discard a frame that may have been composed before the window's capture
    /// affinity changed, so it can never be reflected into the glass.
    pub fn drain(&mut self) {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            if self.dup.AcquireNextFrame(0, &mut info, &mut res).is_ok() {
                let _ = self.dup.ReleaseFrame();
            }
        }
    }

    /// Grab the newest desktop frame covering the physical rectangle
    /// `(sx, sy, w, h)` and downsample it into `cw × ch` BGRA in `out`.
    #[allow(clippy::too_many_arguments)]
    pub fn capture_scaled(
        &mut self,
        sx: i32,
        sy: i32,
        w: u32,
        h: u32,
        cw: u32,
        ch: u32,
        out: &mut Vec<u8>,
    ) -> Capture {
        if w == 0 || h == 0 || cw == 0 || ch == 0 {
            return Capture::NoChange;
        }
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match self.dup.AcquireNextFrame(0, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Capture::NoChange,
                Err(_) => return Capture::Lost,
            }
            let Some(res) = res else {
                let _ = self.dup.ReleaseFrame();
                return Capture::NoChange;
            };
            let tex: ID3D11Texture2D = match res.cast() {
                Ok(t) => t,
                Err(_) => {
                    let _ = self.dup.ReleaseFrame();
                    return Capture::Lost;
                }
            };

            // Clip the requested rectangle to the duplicated output.
            let rx0 = sx - self.out_left;
            let ry0 = sy - self.out_top;
            let x0 = rx0.max(0);
            let y0 = ry0.max(0);
            let x1 = (rx0 + w as i32).min(self.out_w as i32);
            let y1 = (ry0 + h as i32).min(self.out_h as i32);
            if x1 <= x0 || y1 <= y0 {
                let _ = self.dup.ReleaseFrame();
                return Capture::NoChange;
            }
            let src_w = (x1 - x0) as u32;
            let src_h = (y1 - y0) as u32;

            if self.staging.is_none() || self.staging_w < src_w || self.staging_h < src_h {
                let nw = (src_w + 31) & !31;
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: nw,
                    Height: src_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging: Option<ID3D11Texture2D> = None;
                if self.device.CreateTexture2D(&desc, None, Some(&mut staging)).is_err()
                    || staging.is_none()
                {
                    let _ = self.dup.ReleaseFrame();
                    return Capture::Lost;
                }
                self.staging = staging;
                self.staging_w = nw;
                self.staging_h = src_h;
            }
            let staging = self.staging.as_ref().unwrap();
            let bx = D3D11_BOX {
                left: x0 as u32,
                top: y0 as u32,
                front: 0,
                right: x1 as u32,
                bottom: y1 as u32,
                back: 1,
            };
            self.ctx
                .CopySubresourceRegion(staging, 0, 0, 0, 0, &tex, 0, Some(&bx));
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self.ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() {
                let _ = self.dup.ReleaseFrame();
                return Capture::Lost;
            }
            out.resize((cw * ch * 4) as usize, 255);
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData as *const u8;
            let dst = out.as_mut_ptr();
            for y in 0..ch {
                let v = ((y as u64 * src_h as u64) / ch as u64).min((src_h - 1) as u64) as usize;
                let row = base.add(v * pitch);
                for x in 0..cw {
                    let u = ((x as u64 * src_w as u64) / cw as u64).min((src_w - 1) as u64) as usize;
                    let p = row.add(u * 4);
                    let o = ((y * cw + x) * 4) as usize;
                    std::ptr::copy_nonoverlapping(p, dst.add(o), 4);
                }
            }
            self.ctx.Unmap(staging, 0);
            let _ = self.dup.ReleaseFrame();
            Capture::Frame
        }
    }
}
