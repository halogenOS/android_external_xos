// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! A listener added and removed through a method pair, or an interface named as a listener, in
//! AIDL where the project sends changes through a flow.

use std::path::{Component, Path};

use aidl_parser::ast::{Interface, InterfaceElement, Method, Range};

use crate::aidl;
use crate::error::NotParsed;
use crate::shape::{Declaration, DeclarationKind, Hit, Rule, Shape};

pub const SHAPE: Shape = Shape {
    rule: Rule {
        name: "listener pair",
        text: "an interface sends changes through a flow, which calls the collector with the \
               current value first, then with each change",
        sources: &[
            "manifest/AGENTS.md, AIDL HAL ARCHITECTURE",
            "docs/wiki/AIDL-HALs.md, The Flow Pattern",
            "docs/wiki/AIDL-HALs.md, Asynchronous Notifications",
        ],
    },
    reads,
    find,
};

/// Directory of the frozen API snapshots of an AIDL interface. They copy the interface, which is
/// checked where it is defined.
const API_SNAPSHOT_DIRECTORY: &str = "aidl_api";

/// Name endings of the interfaces that send each change through a call.
const LISTENER_KINDS: [&str; 3] = ["Listener", "Callback", "Observer"];

/// The verb of the method that adds a listener, and the verb of the method that removes it.
struct RegistrationVerbs {
    add: &'static str,
    remove: &'static str,
}

const REGISTRATION_VERBS: [RegistrationVerbs; 2] = [
    RegistrationVerbs {
        add: "register",
        remove: "unregister",
    },
    RegistrationVerbs {
        add: "add",
        remove: "remove",
    },
];

fn reads(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "aidl")
        && !path
            .components()
            .any(|component| component == Component::Normal(API_SNAPSHOT_DIRECTORY.as_ref()))
}

fn find(text: &str) -> Result<Vec<Hit>, NotParsed> {
    let aidl = aidl::parse(text)?;
    Ok(aidl
        .item
        .as_interface()
        .map(find_in_interface)
        .unwrap_or_default())
}

fn find_in_interface(interface: &Interface) -> Vec<Hit> {
    let name_without_prefix = interface.name.strip_prefix('I');
    let subject = name_without_prefix.unwrap_or(&interface.name);
    let methods: Vec<&Method> = interface
        .elements
        .iter()
        .filter_map(InterfaceElement::as_method)
        .collect();
    let pairs = methods.iter().filter_map(|add| {
        let (remove_name, listened) = REGISTRATION_VERBS.iter().find_map(|verbs| {
            let listener_type = add.name.strip_prefix(verbs.add)?;
            let listened = strip_listener_kind(listener_type)?;
            Some((format!("{}{listener_type}", verbs.remove), listened))
        })?;
        let remove = methods.iter().find(|method| method.name == remove_name)?;
        Some(Hit {
            declaration: method_declaration(add),
            other_declarations: vec![method_declaration(remove)],
            fits: fitting_collect_declaration(&format!("{subject}{listened}")),
        })
    });
    let listener_interface = name_without_prefix
        .and_then(strip_listener_kind)
        .map(|listened| Hit {
            declaration: Declaration {
                kind: DeclarationKind::Interface,
                name: interface.name.clone(),
                line: line_of(&interface.symbol_range),
            },
            other_declarations: Vec::new(),
            fits: fitting_collect_declaration(listened),
        });
    pairs.chain(listener_interface).collect()
}

/// The part of a listener name in front of its kind, such as `State` in `StateListener`.
fn strip_listener_kind(listener: &str) -> Option<&str> {
    LISTENER_KINDS
        .iter()
        .find_map(|kind| listener.strip_suffix(kind))
}

fn fitting_collect_declaration(subject: &str) -> String {
    format!("oneway void collect(I{subject}Collector collector)")
}

fn method_declaration(method: &Method) -> Declaration {
    Declaration {
        kind: DeclarationKind::Method,
        name: method.name.clone(),
        line: line_of(&method.symbol_range),
    }
}

fn line_of(range: &Range) -> usize {
    range.start.line_col.0
}
