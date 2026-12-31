//! Кто сейчас работает за компьютером.

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::{PWSTR, Result},
};

/// Номер текущего пользователя: подтвердить просьбу может и другой человек — администратор.
pub unsafe fn sid() -> Result<String> {
    let mut token = HANDLE::default();
    OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
    let (mut user, mut size) = ([0u64; 32], 0); // TOKEN_USER и сам номер следом за ним
    let got = GetTokenInformation(token, TokenUser, Some(user.as_mut_ptr() as _), size_of_val(&user) as u32, &mut size);
    let _ = CloseHandle(token);
    got?;
    let mut text = PWSTR::null();
    ConvertSidToStringSidW((*(user.as_ptr() as *const TOKEN_USER)).User.Sid, &mut text)?;
    let sid = String::from_utf16_lossy(text.as_wide());
    LocalFree(Some(HLOCAL(text.0 as _)));
    Ok(sid)
}
