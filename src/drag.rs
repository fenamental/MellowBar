//! Dragging a dropped file out of the island into another application.
//!
//! The shell builds the `IDataObject` (CF_HDROP and friends) for a real file
//! path; we only provide the `IDropSource` that decides whether the drag keeps
//! going, drops or is cancelled. `DoDragDrop` then runs the standard OLE drag
//! loop, so Explorer, browsers, chats and editors accept the file normally.

use std::mem::ManuallyDrop;
use std::ptr::null_mut;

use windows::core::{implement, Error, HRESULT, PCWSTR, Result};
use windows::Win32::Foundation::{
    BOOL, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HGLOBAL, HWND, DRAGDROP_S_CANCEL,
    DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{
    CF_HDROP, DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY,
    DROPEFFECT_MOVE,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{
    BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHCreateStdEnumFmtEtc,
};

#[implement(IDropSource)]
struct FileDropSource;

impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if keys.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            HRESULT(0)
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// The shell data object for a real file, exposing CF_HDROP.
fn file_data_object(path: &str) -> Result<IDataObject> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
        item.BindToHandler(None, &BHID_DataObject)
    }
}

/// Run an OLE drag of `path` until the user drops or cancels. Blocks the
/// calling thread (the UI thread) while dragging.
pub fn drag_file(hwnd: HWND, path: &str) {
    let Ok(data) = file_data_object(path) else {
        return;
    };
    run_drag(hwnd, &data);
}

/// A data object that offers a whole list of files as CF_HDROP, so the
/// "Перетащить все" button can drag every shelved file out in one gesture.
#[implement(IDataObject)]
struct FileListData {
    payload: Vec<u8>,
}

impl IDataObject_Impl for FileListData_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
        let fmt = unsafe { pformatetcin.as_ref() }.ok_or_else(|| Error::from_hresult(E_POINTER))?;
        let hdrop = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        if fmt.cfFormat != hdrop.cfFormat
            || fmt.lindex != -1
            || fmt.tymed & TYMED_HGLOBAL.0 as u32 == 0
        {
            return Err(Error::from_hresult(E_NOTIMPL));
        }
        unsafe {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, self.payload.len())?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                return Err(Error::from_hresult(E_OUTOFMEMORY));
            }
            std::ptr::copy_nonoverlapping(self.payload.as_ptr(), ptr, self.payload.len());
            let _ = GlobalUnlock(hmem);
            Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 {
                    hGlobal: HGLOBAL(hmem.0),
                },
                pUnkForRelease: ManuallyDrop::new(None),
            })
        }
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        let Some(fmt) = (unsafe { pformatetc.as_ref() }) else {
            return HRESULT(E_POINTER.0);
        };
        if fmt.cfFormat == CF_HDROP.0
            && fmt.lindex == -1
            && fmt.tymed & TYMED_HGLOBAL.0 as u32 != 0
        {
            HRESULT(0)
        } else {
            HRESULT(E_NOTIMPL.0)
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        let (Some(src), Some(dst)) = (unsafe { pformatectin.as_ref() }, unsafe {
            pformatetcout.as_mut()
        }) else {
            return HRESULT(E_POINTER.0);
        };
        *dst = *src;
        HRESULT(0)
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(Error::from_hresult(E_NOTIMPL));
        }
        unsafe {
            SHCreateStdEnumFmtEtc(&[FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            }])
        }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Option<&IAdviseSink>,
    ) -> Result<u32> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
        Ok(())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(Error::from_hresult(E_NOTIMPL))
    }
}

/// Drag several real files out of the island at once.
pub fn drag_files(hwnd: HWND, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let data: IDataObject = FileListData {
        payload: crate::system::dropfiles_payload(paths),
    }
    .into();
    run_drag(hwnd, &data);
}

fn run_drag(hwnd: HWND, data: &IDataObject) {
    let source: IDropSource = FileDropSource.into();
    let mut effect = DROPEFFECT_COPY;
    unsafe {
        // The island is a no-activate tool window, so make it the capture
        // owner explicitly; the OLE drag loop looks that window up.
        SetCapture(hwnd);
        let _ = DoDragDrop(
            data,
            &source,
            DROPEFFECT_COPY | DROPEFFECT_MOVE,
            &mut effect,
        );
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;
    use windows::Win32::System::Com::{
        CoInitializeEx, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Ole::{ReleaseStgMedium, CF_HDROP};

    #[test]
    fn shell_data_object_offers_cf_hdrop() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let file = std::env::temp_dir().join("mellowbar_drag_test.txt");
            std::fs::write(&file, b"island").unwrap();
            let path = file.to_string_lossy().to_string();
            let data = file_data_object(&path).unwrap();

            let fmt = FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            assert_eq!(data.QueryGetData(&fmt), HRESULT(0));
            let mut medium = data.GetData(&fmt).unwrap();
            assert_eq!(medium.tymed, TYMED_HGLOBAL.0 as u32);
            ReleaseStgMedium(&mut medium);

            let _ = std::fs::remove_file(file);
        }
    }
}
