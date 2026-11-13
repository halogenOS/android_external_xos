// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The checked shapes, one module each under `src/shapes/`.

use crate::shape::Shape;

/// Declares each shape module and sets `ALL` to the `SHAPE` each one defines. Rust does not
/// discover modules, so each new shape needs its module name in the list below.
macro_rules! shapes {
    ($($module:ident,)*) => {
        $(mod $module;)*

        pub const ALL: &[&Shape] = &[$(&$module::SHAPE),*];
    };
}

shapes! {
    listener_pair,
}
