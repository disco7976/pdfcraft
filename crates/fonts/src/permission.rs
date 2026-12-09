//! What a face's own OS/2 `fsType` lets a document do with its outlines.
//!
//! The one reading of `fsType` in the crate: [`crate::embedding`] asks it whether a complete
//! program may be embedded in an editable document, and the per-character fallback chain asks it
//! whether a face may be a source at all.

use skrifa::{FontRef, Tag, raw::TableProvider};

/// The usage permission `fsType` bits 0 to 3 grant, after resolving several set bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EmbedLevel {
    /// Value 0: the font may be embedded and permanently installed.
    Installable,
    /// Bit 3 (0x0008): embedded in documents that stay editable.
    Editable,
    /// Bit 2 (0x0004): embedded only to view and print the document.
    PreviewPrint,
    /// Value 0x0002 on its own: never embedded.
    Restricted,
    /// Bit 9 (0x0200): only bitmaps may be embedded, never outlines.
    BitmapOnly,
}

/// A face's embedding permission: its [`EmbedLevel`] and whether it must be embedded whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EmbedPermission {
    pub level: EmbedLevel,
    /// Bit 8 (0x0100): the program may only be embedded complete, never as a subset.
    pub no_subsetting: bool,
}

impl EmbedPermission {
    /// Whether the outlines may be embedded in a document that stays editable: Installable or
    /// Editable.
    pub fn editable(self) -> bool {
        matches!(self.level, EmbedLevel::Installable | EmbedLevel::Editable)
    }

    /// Whether the outlines may be embedded at all (also for preview and print only).
    pub fn embeddable(self) -> bool {
        self.editable() || self.level == EmbedLevel::PreviewPrint
    }

    /// The permission `font` declares. A face without an OS/2 table declares no restriction; one
    /// whose OS/2 table is there but unreadable is treated as Restricted, so a damaged table never
    /// grants more than it says.
    pub fn of(font: &FontRef) -> Self {
        match font.os2() {
            Ok(os2) => embed_permission(Some(os2.fs_type())),
            Err(_) if font.table_directory.table_records().iter().any(|r| r.tag() == Tag::new(b"OS/2")) => embed_permission(Some(RESTRICTED)),
            Err(_) => embed_permission(None),
        }
    }
}

const RESTRICTED: u16 = 0x0002;
const PREVIEW_AND_PRINT: u16 = 0x0004;
const EDITABLE: u16 = 0x0008;
const NO_SUBSETTING: u16 = 0x0100;
const BITMAP_ONLY: u16 = 0x0200;

/// The permission an OS/2 `fsType` grants; `None` for a face without an OS/2 table.
///
/// Bits 1 to 3 should be exclusive, but fonts in the wild set several (the TeX Gyre faces carry
/// 0x000C: Preview & Print plus Editable). The OpenType specification resolves that in favour of
/// the least restrictive bit (OS/2 versions 0 to 2) and gives Restricted only to the value 2
/// alone, so an Editable bit wins over Preview & Print or Restricted. Applied whatever the OS/2
/// version, since later versions only forbid setting several bits. Bitmap-only (0x0200) wins over
/// all of them: there are no outlines to embed.
pub fn embed_permission(fs_type: Option<u16>) -> EmbedPermission {
    let Some(fs_type) = fs_type else { return EmbedPermission { level: EmbedLevel::Installable, no_subsetting: false } };
    let level = if fs_type & BITMAP_ONLY != 0 {
        EmbedLevel::BitmapOnly
    } else if fs_type & EDITABLE != 0 {
        EmbedLevel::Editable
    } else if fs_type & PREVIEW_AND_PRINT != 0 {
        EmbedLevel::PreviewPrint
    } else if fs_type & RESTRICTED != 0 {
        EmbedLevel::Restricted
    } else {
        EmbedLevel::Installable
    };
    EmbedPermission { level, no_subsetting: fs_type & NO_SUBSETTING != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_bits_resolve_to_the_least_restrictive_and_bitmap_only_refuses() {
        let level = |fs| embed_permission(Some(fs)).level;
        assert_eq!(level(0x0000), EmbedLevel::Installable);
        assert_eq!(level(0x0002), EmbedLevel::Restricted);
        assert_eq!(level(0x0004), EmbedLevel::PreviewPrint);
        assert_eq!(level(0x0008), EmbedLevel::Editable);
        assert_eq!(level(0x0006), EmbedLevel::PreviewPrint, "Preview & Print over Restricted");
        assert_eq!(level(0x000C), EmbedLevel::Editable, "Editable over Preview & Print");
        assert_eq!(level(0x0100), EmbedLevel::Installable);
        assert_eq!(level(0x0104), EmbedLevel::PreviewPrint);
        assert_eq!(level(0x0200), EmbedLevel::BitmapOnly);
        assert_eq!(level(0x0208), EmbedLevel::BitmapOnly, "no outlines to embed, whatever else is set");
        assert_eq!(embed_permission(None).level, EmbedLevel::Installable, "no OS/2 table, no restriction");
        assert!(embed_permission(Some(0x0104)).no_subsetting && !embed_permission(Some(0x0004)).no_subsetting);
        assert!(!embed_permission(None).no_subsetting);
    }

    #[test]
    fn only_installable_and_editable_stay_editable() {
        for fs in [0x0000, 0x0008, 0x000C, 0x000A, 0x0100, 0x0108] {
            assert!(embed_permission(Some(fs)).editable(), "{fs:#06x}");
        }
        for fs in [0x0002, 0x0004, 0x0006, 0x0200, 0x0208] {
            assert!(!embed_permission(Some(fs)).editable(), "{fs:#06x}");
        }
        assert!(embed_permission(Some(0x0004)).embeddable());
        assert!(!embed_permission(Some(0x0002)).embeddable() && !embed_permission(Some(0x0200)).embeddable());
    }
}
