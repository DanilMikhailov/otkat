//! Свой датчик температуры процессора. Прочесть её может только драйвер ядра, поэтому с согласия пользователя один раз
//! ставятся подписанный драйвер PawnIO и служба Windows: копия этой программы, которая раз в секунду спрашивает
//! у драйвера одно число и кладёт его в общую память. Сам «Откат» остаётся без прав администратора.
//! Служба ничего не принимает от других программ и лежит в Program Files, где подменить её без администратора нельзя.

use crate::{
    fail, log, note, others,
    pinned::{AMD, FROM, INTEL, SETUP},
    store, update,
};
use std::{
    arch::x86_64::__cpuid,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed},
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{
            Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
            Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            Com::CoTaskMemFree,
            IO::DeviceIoControl,
            Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE},
            Services::*,
            Threading::{CreateMutexW, GetExitCodeProcess, INFINITE, ReleaseMutex, WaitForSingleObject},
        },
        UI::Shell::{
            FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath,
            ShellExecuteExW,
        },
    },
    core::{Error, HRESULT, HSTRING, PCWSTR, PWSTR, Result, w},
};

/// С этими словами программа ставит датчик, убирает его и работает службой.
pub const INSTALL: &str = "/sensor-install";
pub const REMOVE: &str = "/sensor-remove";
pub const SERVICE: &str = "/sensor-service";
const NAME: PCWSTR = w!("OtkatSensor");
const SHARED: &str = r"Global\OtkatSensor";
/// По этому числу видно, что память наша и понятного нам вида.
const MAGIC: u32 = u32::from_be_bytes(*b"OTK1");

/// Идёт установка или удаление.
pub static BUSY: AtomicBool = AtomicBool::new(false);

// --- процессор ---------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Chip {
    /// Сколько градусов первые Ryzen прибавляют к настоящим.
    Amd(f32),
    Intel,
}

/// None — такой процессор читать не умеем: у старых AMD всё устроено иначе.
fn chip() -> Option<Chip> {
    let text = |parts: &[u32]| parts.iter().flat_map(|v| v.to_le_bytes()).map(char::from).collect::<String>();
    let vendor = __cpuid(0);
    let sign = __cpuid(1).eax;
    let family = (sign >> 8 & 15) + (sign >> 20 & 255);
    let brand: String = (0x8000_0002..=0x8000_0004u32)
        .map(__cpuid)
        .map(|part| text(&[part.eax, part.ebx, part.ecx, part.edx]))
        .collect();
    match text(&[vendor.ebx, vendor.edx, vendor.ecx]).as_str() {
        "AuthenticAMD" if family >= 0x17 => Some(Chip::Amd(excess(&brand))),
        "GenuineIntel" => Some(Chip::Intel),
        _ => None,
    }
}

/// Таблица из драйвера k10temp в Linux.
fn excess(brand: &str) -> f32 {
    let one = |names: &[&str]| names.iter().any(|name| brand.contains(name));
    match () {
        _ if one(&["1600X", "1700X", "1800X"]) => 20.0,
        _ if one(&["Threadripper 19", "Threadripper 29"]) => 27.0,
        _ if one(&["2700X"]) => 10.0,
        _ => 0.0,
    }
}

/// Регистр AMD: восьмые доли градуса в старших битах и пометка, что шкала сдвинута на 49.
fn amd(raw: u32, excess: f32) -> f32 {
    let shifted = raw & 0x80000 != 0 || raw & 0x30000 == 0x30000;
    (raw >> 21) as f32 / 8.0 - if shifted { 49.0 } else { 0.0 } - excess
}

/// Регистры Intel: предел и сколько до него осталось. None — показание ещё не готово.
fn intel(limit: u64, status: u64) -> Option<f32> {
    let limit = match limit >> 16 & 0xFF {
        0 => 100,
        known => known,
    };
    (status & 0x8000_0000 != 0).then_some(limit as f32 - (status >> 16 & 0x7F) as f32)
}

/// Драйвер с загруженным в него модулем. Модуль подписан и сам решает, какие регистры можно читать.
struct Pawn(HANDLE);

impl Pawn {
    unsafe fn open() -> Result<Self> {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let access = (GENERIC_READ | GENERIC_WRITE).0;
        let path = w!(r"\\?\GLOBALROOT\Device\PawnIO");
        CreateFileW(path, access, share, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).map(Self)
    }

    unsafe fn load(module: &[u8]) -> Result<Self> {
        let pawn = Self::open()?;
        const LOAD: u32 = 41394 << 16 | 0x821 << 2;
        DeviceIoControl(pawn.0, LOAD, Some(module.as_ptr() as _), module.len() as u32, None, 0, None, None)?;
        Ok(pawn)
    }

    /// Вызывает функцию модуля с одним числом и возвращает одно.
    unsafe fn call(&self, name: &str, value: u64) -> Result<u64> {
        const EXECUTE: u32 = 41394 << 16 | 0x841 << 2;
        let mut question = [0u8; 40]; // имя, 32 байта, и число
        question[..name.len()].copy_from_slice(name.as_bytes());
        question[32..].copy_from_slice(&value.to_le_bytes());
        let (mut answer, mut got) = (0u64, 0);
        let (from, to) = (Some(question.as_ptr() as _), Some(&raw mut answer as _));
        DeviceIoControl(self.0, EXECUTE, from, 40, to, 8, Some(&mut got), None)?;
        if got == 8 { Ok(answer) } else { Err(ERROR_INVALID_DATA.into()) }
    }

    unsafe fn cpu(&self, chip: Chip) -> Result<f32> {
        let degrees = match chip {
            Chip::Amd(excess) => {
                // Через ту же пару регистров процессор спрашивают и другие программы, и очередь у них общая.
                let turn = CreateMutexW(None, false, w!(r"Global\Access_PCI"))?;
                let ours = matches!(WaitForSingleObject(turn, 500), WAIT_OBJECT_0 | WAIT_ABANDONED);
                let raw = if ours { self.call("ioctl_read_smn", 0x59800) } else { Err(ERROR_BUSY.into()) };
                if ours {
                    let _ = ReleaseMutex(turn);
                }
                let _ = CloseHandle(turn);
                amd(raw? as u32, excess)
            }
            Chip::Intel => {
                let limit = self.call("ioctl_read_msr", 0x1A2).unwrap_or(0);
                // У совсем старых нет датчика на весь кристалл, тогда спрашиваем ядро.
                let whole = self.call("ioctl_read_msr", 0x1B1).ok().and_then(|status| intel(limit, status));
                match whole {
                    Some(degrees) => degrees,
                    None => intel(limit, self.call("ioctl_read_msr", 0x19C)?).unwrap_or(f32::NAN),
                }
            }
        };
        if (1.0..130.0).contains(&degrees) { Ok(degrees) } else { Err(ERROR_INVALID_DATA.into()) }
    }
}

impl Drop for Pawn {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

// --- служба ------------------------------------------------------------------------------------

/// Что лежит в общей памяти: метка, счётчик ударов сердца, градусы и код последней ошибки.
type Shared = [AtomicU32; 4];

static STOP: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicIsize = AtomicIsize::new(0);

/// Работает службой, пока Windows не попросит закончить.
pub unsafe fn serve() -> Result<()> {
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(NAME.0 as _), lpServiceProc: Some(body) },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    StartServiceCtrlDispatcherW(table.as_ptr())
}

unsafe fn report(state: SERVICE_STATUS_CURRENT_STATE) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        ..Default::default()
    };
    let _ = SetServiceStatus(SERVICE_STATUS_HANDLE(STATUS.load(Relaxed) as _), &status);
}

unsafe extern "system" fn control(code: u32) {
    if matches!(code, SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN) {
        STOP.store(true, Relaxed);
        report(SERVICE_STOP_PENDING);
    }
}

unsafe extern "system" fn body(_: u32, _: *mut PWSTR) {
    if let Ok(handle) = RegisterServiceCtrlHandlerW(NAME, Some(control)) {
        STATUS.store(handle.0 as isize, Relaxed);
        report(SERVICE_RUNNING);
        let _ = measure();
        report(SERVICE_STOPPED);
    }
}

unsafe fn measure() -> Result<()> {
    // Писать может только сама служба, читать — любой вошедший в Windows.
    let mut rights = PSECURITY_DESCRIPTOR::default();
    let text = w!("D:P(A;;GA;;;SY)(A;;GR;;;AU)");
    ConvertStringSecurityDescriptorToSecurityDescriptorW(text, SDDL_REVISION_1, &mut rights, None)?;
    let rights = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: rights.0,
        ..Default::default()
    };
    let size = size_of::<Shared>();
    let name = HSTRING::from(SHARED);
    let map = CreateFileMappingW(INVALID_HANDLE_VALUE, Some(&rights), PAGE_READWRITE, 0, size as u32, &name)?;
    let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, size);
    let shared = (view.Value as *const Shared).as_ref().ok_or_else(Error::from_thread)?;
    shared[0].store(MAGIC, Relaxed);

    let chip = chip().ok_or(ERROR_NOT_SUPPORTED)?;
    let module = fs::read(std::env::current_exe()?.with_file_name("module.bin"))?;
    let mut pawn = None;
    while !STOP.load(Relaxed) {
        let degrees = match &pawn {
            Some(pawn) => Pawn::cpu(pawn, chip),
            None => Pawn::load(&module).and_then(|new| pawn.insert(new).cpu(chip)),
        };
        match degrees {
            Ok(degrees) => {
                shared[2].store(degrees.to_bits(), Relaxed);
                shared[3].store(0, Relaxed);
            }
            Err(e) => {
                pawn = None; // драйвер могли обновить или убрать; попробуем заново
                shared[2].store(f32::NAN.to_bits(), Relaxed);
                shared[3].store(e.code().0 as u32, Relaxed);
            }
        }
        shared[1].fetch_add(1, Relaxed);
        thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

// --- «Откат» спрашивает службу -----------------------------------------------------------------

/// Установлен ли датчик.
pub fn on() -> bool {
    unsafe {
        let Ok(manager) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return false };
        let service = OpenServiceW(manager, NAME, SERVICE_QUERY_STATUS);
        let _ = CloseServiceHandle(manager);
        service.map(|service| drop(CloseServiceHandle(service))).is_ok()
    }
}

/// Последнее показание службы. Зовётся раз в секунду: если счётчик замер, служба остановлена.
#[derive(Default)]
pub struct Reader {
    beat: u32,
    silent: u32,
}

impl Reader {
    pub fn cpu(&mut self) -> Option<f32> {
        let bytes = others::shared(SHARED)?;
        let word = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        if bytes.len() < size_of::<Shared>() || word(0) != MAGIC {
            return None;
        }
        self.silent = if word(1) == self.beat { self.silent + 1 } else { 0 };
        self.beat = word(1);
        if word(3) != 0 {
            log(format!("Датчик процессора: {}", Error::from_hresult(HRESULT(word(3) as i32))));
        }
        Some(f32::from_bits(word(2))).filter(|v| (1.0..130.0).contains(v) && self.silent < 5)
    }
}

/// Просит Windows поставить датчик или убрать его. Спросит подтверждение.
pub fn set(on: bool) {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    thread::spawn(move || {
        match unsafe { elevate(if on { INSTALL } else { REMOVE }) } {
            Ok(()) if on => {
                // Ради неё датчик и ставили: сразу показываем поверх игры и на графике.
                store(|c| {
                    for list in [&mut c.metrics, &mut c.temps] {
                        if !list.iter().any(|id| id == "cpu_temp") {
                            list.push("cpu_temp".into());
                        }
                    }
                });
                note("Датчик процессора включён", "Температура появится через пару секунд.".into());
            }
            Ok(()) => {
                note("Датчик процессора убран", "Драйвер PawnIO удаляется отдельно, в параметрах Windows.".into())
            }
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => {}
            Err(e) => fail("Датчик процессора не изменился", e.to_string()),
        }
        BUSY.store(false, Relaxed);
    });
}

/// Для удаления программы: ждёт, пока датчик уберётся.
pub fn elevated_remove() -> Result<()> {
    unsafe { elevate(REMOVE) }
}

/// Запускает эту же программу с правами администратора и ждёт, чем кончится.
unsafe fn elevate(word: &str) -> Result<()> {
    let (exe, word) = (HSTRING::from(std::env::current_exe()?.as_path()), HSTRING::from(word));
    let mut run = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(word.as_ptr()),
        ..Default::default()
    };
    ShellExecuteExW(&mut run)?;
    WaitForSingleObject(run.hProcess, INFINITE);
    let mut code = 0;
    let done = GetExitCodeProcess(run.hProcess, &mut code);
    let _ = CloseHandle(run.hProcess);
    done?;
    HRESULT(code as i32).ok()
}

// --- с правами администратора ------------------------------------------------------------------

unsafe fn home() -> Result<PathBuf> {
    let path = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
    let folder = String::from_utf16_lossy(path.as_wide());
    CoTaskMemFree(Some(path.0 as _));
    Ok(PathBuf::from(folder).join("Otkat"))
}

/// Ставит драйвер, если его ещё нет, и службу. Прежнюю службу заменяет.
pub unsafe fn install() -> Result<()> {
    let module = match chip().ok_or(ERROR_NOT_SUPPORTED)? {
        Chip::Amd(_) => AMD,
        Chip::Intel => INTEL,
    };
    let module = fetch(module)?;
    let home = home()?;
    forget()?;
    fs::create_dir_all(&home)?;
    if Pawn::open().is_err() {
        let setup = home.join("PawnIO_setup.exe");
        fs::write(&setup, fetch(SETUP)?)?;
        let done = Command::new(&setup).args(["-install", "-silent"]).status();
        let _ = fs::remove_file(&setup);
        done?;
        Pawn::open()?; // не поставился — Windows скажет почему
    }
    fs::write(home.join("module.bin"), &module)?;
    let exe = home.join("otkat-sensor.exe");
    fs::write(&exe, fs::read(std::env::current_exe()?)?)?; // не copy: та перенесла бы и пометку «из интернета»
    let start = HSTRING::from(format!("\"{}\" {SERVICE}", exe.display()));
    let manager = OpenSCManagerW(None, None, SC_MANAGER_CREATE_SERVICE)?;
    let service = CreateServiceW(
        manager,
        NAME,
        w!("Otkat: CPU temperature"),
        SERVICE_START,
        SERVICE_WIN32_OWN_PROCESS,
        SERVICE_AUTO_START,
        SERVICE_ERROR_NORMAL,
        &start,
        None,
        None,
        None,
        None,
        None,
    );
    let started = service.and_then(|service| {
        let started = StartServiceW(service, None);
        let _ = CloseServiceHandle(service);
        started
    });
    let _ = CloseServiceHandle(manager);
    started
}

pub unsafe fn remove() -> Result<()> {
    forget()?;
    let home = home()?;
    for file in ["otkat-sensor.exe", "module.bin"] {
        let _ = fs::remove_file(home.join(file));
    }
    let _ = fs::remove_dir(home); // если там лежит что-то ещё, папка останется
    Ok(())
}

/// Останавливает службу и стирает её из списка. Нет её — и хорошо.
unsafe fn forget() -> Result<()> {
    let manager = OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?;
    let done = match OpenServiceW(manager, NAME, SERVICE_STOP | SERVICE_QUERY_STATUS | 0x10000 /* DELETE */) {
        Ok(service) => {
            let mut status = SERVICE_STATUS::default();
            let _ = ControlService(service, SERVICE_CONTROL_STOP, &mut status);
            for _ in 0..50 {
                if QueryServiceStatus(service, &mut status).is_err() || status.dwCurrentState == SERVICE_STOPPED {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            let done = DeleteService(service);
            let _ = CloseServiceHandle(service);
            thread::sleep(Duration::from_millis(500)); // файл службы освобождается чуть позже
            done
        }
        Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(()),
        Err(e) => Err(e),
    };
    let _ = CloseServiceHandle(manager);
    done
}

/// Скачивает файл и сверяет его сумму.
unsafe fn fetch((path, sum): (&str, &str)) -> Result<Vec<u8>> {
    let bytes = update::download("raw.githubusercontent.com", 443, &format!("{FROM}{path}"))?;
    if digest(&bytes) == sum { Ok(bytes) } else { Err(ERROR_CRC.into()) }
}

unsafe fn digest(bytes: &[u8]) -> String {
    let mut sum = [0u8; 32];
    let _ = BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut sum);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

/// Пометка «из интернета»: из-за неё Windows при запуске показывает предупреждение SmartScreen.
fn mark(exe: &Path) -> PathBuf {
    let mut path = exe.as_os_str().to_owned();
    path.push(":Zone.Identifier");
    path.into()
}

pub fn marked() -> bool {
    std::env::current_exe().is_ok_and(|exe| fs::metadata(mark(&exe)).is_ok())
}

/// То же, что галочка «Разблокировать» в свойствах файла. Только по просьбе пользователя.
pub fn unmark() -> Result<()> {
    Ok(fs::remove_file(mark(&std::env::current_exe()?))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degrees_from_registers() {
        assert_eq!(amd(0x3F0 << 20, 0.0), 63.0); // 504 восьмых
        assert_eq!(amd(0x7E0 << 20 | 0x80000, 0.0), 77.0); // сдвинутая шкала
        assert_eq!(amd(0x7E0 << 20 | 0x30000, 10.0), 67.0);
        assert_eq!((excess("AMD Ryzen 7 2700X Eight-Core"), excess("AMD Ryzen 7 9800X3D")), (10.0, 0.0));
        assert_eq!(intel(105 << 16, 0x8000_0000 | 40 << 16), Some(65.0));
        assert_eq!((intel(0, 0x8000_0000 | 40 << 16), intel(105 << 16, 40 << 16)), (Some(60.0), None));
        chip(); // на любом процессоре не падает
    }

    #[test]
    fn files_are_checked() {
        let sum = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(unsafe { digest(b"abc") }, sum);
    }
}
