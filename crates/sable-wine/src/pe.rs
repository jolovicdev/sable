//! Inspection of Windows executables: target architecture, subsystem and embedded icon.

use camino::Utf8Path;
use pelite::pe32::Pe as _;
use pelite::pe64::Pe as _;
use pelite::{FileMap, PeFile};
use sable_core::SableError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeArch {
    X86,
    X64,
    Arm64,
    Other(u16),
}

macro_rules! pe_map {
    ($path:expr, |$pe:ident| $body:expr) => {{
        let p: &Utf8Path = $path;
        let err = |e: &dyn std::fmt::Display| {
            SableError::invalid(format!("{p} is not a readable Windows executable: {e}"))
        };
        let map = FileMap::open(p.as_std_path()).map_err(|e| err(&e))?;
        Ok(match PeFile::from_bytes(&map).map_err(|e| err(&e))? {
            PeFile::T32($pe) => $body,
            PeFile::T64($pe) => $body,
        })
    }};
}

/// Machine type from the COFF header.
pub fn arch(path: &Utf8Path) -> Result<PeArch, SableError> {
    pe_map!(path, |pe| match pe.file_header().Machine {
        0x014c => PeArch::X86,
        0x8664 => PeArch::X64,
        0xaa64 => PeArch::Arm64,
        other => PeArch::Other(other),
    })
}

/// The `ProductName` from the executable's version information, when it has one.
pub fn product_name(path: &Utf8Path) -> Result<Option<String>, SableError> {
    pe_map!(path, |pe| {
        pe.resources()
            .ok()
            .and_then(|r| r.version_info().ok())
            .and_then(|i| {
                i.translation()
                    .iter()
                    .find_map(|&lang| i.value(lang, "ProductName"))
                    .map(|n| n.trim().to_string())
                    .filter(|n| !n.is_empty())
            })
    })
}

/// Whether the executable targets the console subsystem (`IMAGE_SUBSYSTEM_WINDOWS_CUI`).
pub fn is_console(path: &Utf8Path) -> Result<bool, SableError> {
    pe_map!(path, |pe| pe.optional_header().Subsystem == 3)
}

/// The first icon group of the executable as a complete `.ico` file, if it has one.
pub fn icon(path: &Utf8Path) -> Result<Option<Vec<u8>>, SableError> {
    pe_map!(path, |pe| {
        pe.resources().ok().and_then(|res| {
            res.icons().flatten().find_map(|(_, group)| {
                let mut out = Vec::new();
                (group.write(&mut out).is_ok() && !out.is_empty()).then_some(out)
            })
        })
    })
}
