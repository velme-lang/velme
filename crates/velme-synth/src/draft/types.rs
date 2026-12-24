//! The types of a draft's items, each held once however often it is used (R-DRAFT-17).

use std::collections::HashMap;

use serde::Serialize;
use velme_diagnostics::Diagnostic;
use velme_sema::hir::{self, Program};

/// An entry of [`super::Draft::types`]. The place of a type in that list stands for it everywhere, in other entries too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "t")]
pub enum TypeEntry {
    /// `Number`.
    Number,
    /// `Text`.
    Text,
    /// `Date`.
    Date,
    /// `Boolean`.
    Boolean,
    /// The type of `nothing`.
    Nothing,
    /// `T?`.
    Optional {
        /// The place of `T`.
        of: usize,
    },
    /// `List<T>`.
    List {
        /// The place of `T`.
        of: usize,
    },
    /// A record. `value` in the condition of a record type is one, without that condition.
    Record {
        /// The name of its [`super::TypeItem`].
        name: String,
    },
    /// A type with a condition or a closed set of values.
    Domain {
        /// The name of its [`super::TypeItem`].
        name: String,
    },
}

/// The types met so far, in order of first use; the parts of a type come before it.
pub(super) struct Types<'p> {
    program: &'p Program,
    entries: Vec<TypeEntry>,
    places: HashMap<hir::Type, usize>,
}

impl<'p> Types<'p> {
    pub(super) fn new(program: &'p Program) -> Self {
        Types {
            program,
            entries: Vec::new(),
            places: HashMap::new(),
        }
    }

    /// The place of `ty`, which gets an entry if it has none yet.
    pub(super) fn place(&mut self, ty: &hir::Type) -> Result<usize, Diagnostic> {
        if let Some(&place) = self.places.get(ty) {
            return Ok(place);
        }
        let missing = Diagnostic::internal_error;
        let entry = match ty {
            hir::Type::Number => TypeEntry::Number,
            hir::Type::Text => TypeEntry::Text,
            hir::Type::Date => TypeEntry::Date,
            hir::Type::Boolean => TypeEntry::Boolean,
            hir::Type::Nothing => TypeEntry::Nothing,
            hir::Type::Optional(inner) => TypeEntry::Optional { of: self.place(inner)? },
            hir::Type::List(inner) => TypeEntry::List { of: self.place(inner)? },
            hir::Type::Record(id) => TypeEntry::Record {
                name: self.program.record(*id).ok_or_else(missing)?.name.clone(),
            },
            hir::Type::Domain(id, _) => TypeEntry::Domain {
                name: self.program.domain(*id).ok_or_else(missing)?.name.clone(),
            },
            // Maps are only in a body (D-213), and a checked program has no error.
            hir::Type::Map(..) | hir::Type::Entry(..) | hir::Type::Error => return Err(missing()),
        };
        let place = self.entries.len();
        self.entries.push(entry);
        self.places.insert(ty.clone(), place);
        Ok(place)
    }

    pub(super) fn into_entries(self) -> Vec<TypeEntry> {
        self.entries
    }
}
