use anyhow::{Context, Result, ensure};
use std::{cell::RefCell, os::windows::ffi::OsStringExt, path::PathBuf, sync::Arc};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::*,
        UI::{
            Shell::*,
            WindowsAndMessaging::{KillTimer, SetTimer},
        },
    },
    core::{HSTRING, Interface},
};

use crate::platform::windows::{pick, say};

type Active = Arc<dyn Fn() -> bool + Send + Sync>;

thread_local! {
    static PROMPT: RefCell<Option<(IFileDialog, Active)>> = const { RefCell::new(None) };
}

unsafe extern "system" fn watch_prompt(_: HWND, _: u32, _: usize, _: u32) {
    let prompt = PROMPT.with_borrow(|slot| {
        slot.as_ref()
            .map(|(dialog, active)| (dialog.clone(), active.clone()))
    });
    if let Some((dialog, active)) = prompt
        && !active()
    {
        // SAFETY: the timer is dispatched on the STA that owns this dialog.
        unsafe {
            let _ = dialog.Close(ERROR_CANCELLED.to_hresult());
        }
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this guard exists only after successful STA initialization.
        unsafe { CoUninitialize() };
    }
}

struct PromptTimer(usize);
impl Drop for PromptTimer {
    fn drop(&mut self) {
        // SAFETY: this timer was registered on the same thread.
        unsafe {
            let _ = KillTimer(None, self.0);
        }
        PROMPT.with_borrow_mut(|slot| {
            slot.take();
        });
    }
}

pub(super) fn choose(incoming_name: Option<&str>, active: Active) -> Result<Option<PathBuf>> {
    if !active() {
        return Ok(None);
    }
    // SAFETY: the dialog and PIDL data stay on the initialized STA. The returned string is
    // task-allocator owned and freed immediately after copying.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let ctx = CLSCTX_INPROC_SERVER;
        let dialog: IFileDialog = if let Some(name) = incoming_name {
            let save: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, ctx)?;
            save.SetTitle(&HSTRING::from(say!(
                "Rustyshine — принять файл «{name}»",
                "Rustyshine — receive the file “{name}”"
            )))?;
            save.SetFileName(&HSTRING::from("Rustyshine-download"))?;
            save.SetOkButtonLabel(&HSTRING::from(pick(
                "Принять и сохранить",
                "Receive and save",
            )))?;
            save.cast()?
        } else {
            let open: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, ctx)?;
            open.SetTitle(&HSTRING::from(pick(
                "Rustyshine — отправить файл клиенту",
                "Rustyshine — send a file to the client",
            )))?;
            open.SetOkButtonLabel(&HSTRING::from(pick("Предложить файл", "Offer the file")))?;
            open.cast()?
        };
        dialog.SetOptions(
            FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR
                | if incoming_name.is_some() {
                    FOS_NOREADONLYRETURN
                } else {
                    FOS_FILEMUSTEXIST
                },
        )?;
        let timer = SetTimer(None, 0, 100, Some(watch_prompt));
        ensure!(timer != 0, "Windows clipboard dialog timer");
        PROMPT.with_borrow_mut(|slot| *slot = Some((dialog.clone(), active.clone())));
        let _timer = PromptTimer(timer);
        match dialog.Show(None) {
            Ok(()) if active() => {}
            Ok(()) => return Ok(None),
            Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let result = path.as_wide();
        let output =
            (!result.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_wide(result)));
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(
            output.context("Windows clipboard dialog returned no path")?,
        ))
    }
}
