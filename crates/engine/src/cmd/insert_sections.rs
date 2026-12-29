//! The five-slot sections the insert slots are shown in: in Track › Bypass Inserts.

use soundcraft_model::INSERT_SLOTS;

/// How many insert slots a section holds.
pub const SECTION_SLOTS: usize = 5;

/// Five insert slots that are shown, hidden and bypassed together.
pub struct InsertSection {
    /// The section's id in the Mix window's views, and its Edit window column.
    pub id: &'static str,
    /// Its name in the menus.
    pub label: &'static str,
    /// Its first slot.
    pub first: usize,
}

const ALL: [InsertSection; 5] = [
    InsertSection { id: "inserts_ae", label: "Inserts A-E", first: 0 },
    InsertSection { id: "inserts_fj", label: "Inserts F-J", first: 5 },
    InsertSection { id: "inserts_ko", label: "Inserts K-O", first: 10 },
    InsertSection { id: "inserts_pt", label: "Inserts P-T", first: 15 },
    InsertSection { id: "inserts_uy", label: "Inserts U-Y", first: 20 },
];

// A slot outside the sections would hold a plugin that no window shows.
const _: () = assert!(INSERT_SLOTS.is_multiple_of(SECTION_SLOTS) && INSERT_SLOTS <= ALL.len() * SECTION_SLOTS);

/// The sections a track's insert slots fill, first to last.
pub const INSERT_SECTIONS: &[InsertSection] = ALL.split_at(INSERT_SLOTS / SECTION_SLOTS).0;

/// How many sections follow A-E and F-J, for the commands made for each of them.
pub(super) const FURTHER_SECTIONS: usize = INSERT_SECTIONS.len().saturating_sub(2);
