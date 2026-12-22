use std::path::Path;
use std::ptr;
use std::thread;
use std::time::Duration;

use tauri::image::Image;
use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_HDROP};

const DIB_HEADER: u32 = 40;
const DROPFILES_HEADER: u32 = 20;

type Entry = (u32, Vec<u8>);

fn file_list(path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for field in [DROPFILES_HEADER, 0, 0, 0, 1] {
        out.extend_from_slice(&field.to_le_bytes());
    }
    for unit in path.encode_utf16().chain([0, 0]) {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn bitmap(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let row = width as usize * 4;
    let size = row * height as usize;
    let mut out = Vec::with_capacity(DIB_HEADER as usize + size);
    out.extend_from_slice(&DIB_HEADER.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for line in rgba.chunks_exact(row).rev() {
        for pixel in line.chunks_exact(4) {
            out.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    out
}

fn entries(path: &Path) -> Result<Vec<Entry>, String> {
    let full = path.to_str().ok_or_else(|| "Caminho de arquivo invalido.".to_owned())?;
    if !path.is_file() {
        return Err(format!("Arquivo nao encontrado em {full}"));
    }
    let mut out = vec![(u32::from(CF_HDROP), file_list(full))];
    if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("png")) {
        let png = std::fs::read(path).map_err(|e| format!("Nao foi possivel ler a imagem: {e}"))?;
        let image = Image::from_bytes(&png).map_err(|e| format!("Imagem PNG invalida: {e}"))?;
        out.push((u32::from(CF_DIB), bitmap(image.rgba(), image.width(), image.height())));
        let name: Vec<u16> = "PNG\0".encode_utf16().collect();
        let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
        if format != 0 {
            out.push((format, png));
        }
    }
    Ok(out)
}

fn open(owner: HWND) -> Result<(), String> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(owner) } != 0 {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err("A area de transferencia esta em uso por outro programa.".to_owned())
}

fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
    let failed = || format!("Falha na area de transferencia: {}", std::io::Error::last_os_error());
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if handle.is_null() {
            return Err(failed());
        }
        let target = GlobalLock(handle);
        if target.is_null() {
            let error = failed();
            GlobalFree(handle);
            return Err(error);
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
        GlobalUnlock(handle);
        if SetClipboardData(format, handle).is_null() {
            let error = failed();
            GlobalFree(handle);
            return Err(error);
        }
    }
    Ok(())
}

fn write(owner: HWND, entries: &[Entry]) -> Result<(), String> {
    open(owner)?;
    let result = if unsafe { EmptyClipboard() } == 0 {
        Err(format!("Nao foi possivel limpar a area de transferencia: {}", std::io::Error::last_os_error()))
    } else {
        entries.iter().try_for_each(|(format, bytes)| put(*format, bytes))
    };
    unsafe { CloseClipboard() };
    result
}

#[tauri::command(async)]
pub(crate) fn copy_file_to_clipboard(window: tauri::Window, path: String) -> Result<(), String> {
    let entries = entries(Path::new(&path))?;
    let owner = window.hwnd().map_err(|e| format!("Janela indisponivel: {e}"))?;
    write(owner.0, &entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(bytes: &[u8]) -> Vec<u16> {
        bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect()
    }

    #[test]
    fn file_list_is_a_double_terminated_wide_dropfiles_block() {
        let block = file_list("C:\\a b\\ç.png");
        assert_eq!(&block[..4], &20u32.to_le_bytes());
        assert_eq!(&block[16..20], &1u32.to_le_bytes());
        let mut expected: Vec<u16> = "C:\\a b\\ç.png".encode_utf16().collect();
        expected.extend([0, 0]);
        assert_eq!(words(&block[20..]), expected);
    }

    #[test]
    fn bitmap_is_bottom_up_bgra() {
        let dib = bitmap(&[1, 2, 3, 4, 5, 6, 7, 8], 1, 2);
        assert_eq!(dib.len(), 48);
        assert_eq!(&dib[4..12], &[1, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(&dib[40..], &[7, 6, 5, 8, 3, 2, 1, 4]);
    }

    #[test]
    #[ignore = "switches the process window station, run it alone with --ignored"]
    fn round_trips_through_an_isolated_clipboard() {
        use windows_sys::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable};
        use windows_sys::Win32::System::Memory::GlobalSize;
        use windows_sys::Win32::System::StationsAndDesktops::{
            CreateDesktopW, CreateWindowStationW, SetProcessWindowStation, SetThreadDesktop,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, HWND_MESSAGE};

        let name: Vec<u16> = "droiddock-clipboard-test\0".encode_utf16().collect();
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let owner = unsafe {
            let station = CreateWindowStationW(ptr::null(), 0, 0x37F, ptr::null());
            assert!(!station.is_null(), "{}", std::io::Error::last_os_error());
            assert_ne!(SetProcessWindowStation(station), 0);
            let desktop = CreateDesktopW(name.as_ptr(), ptr::null(), ptr::null(), 0, 0x1000_0000, ptr::null());
            assert!(!desktop.is_null(), "{}", std::io::Error::last_os_error());
            assert_ne!(SetThreadDesktop(desktop), 0);
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(!owner.is_null(), "{}", std::io::Error::last_os_error());

        let file = std::env::temp_dir().join(format!("droiddock-clip-{}.png", std::process::id()));
        std::fs::write(&file, include_bytes!("../icons/32x32.png")).unwrap();
        let written = entries(&file).unwrap();
        write(owner, &written).unwrap();

        open(owner).unwrap();
        for (format, bytes) in &written {
            unsafe {
                assert_ne!(IsClipboardFormatAvailable(*format), 0, "format {format}");
                let handle = GetClipboardData(*format);
                assert!(!handle.is_null(), "format {format}");
                assert!(GlobalSize(handle) >= bytes.len(), "format {format}");
                let data = GlobalLock(handle).cast::<u8>();
                assert_eq!(std::slice::from_raw_parts(data, bytes.len()), bytes.as_slice(), "format {format}");
                GlobalUnlock(handle);
            }
        }
        unsafe { CloseClipboard() };
        std::fs::remove_file(&file).unwrap();
        assert_eq!(written.len(), 3);
    }
}
