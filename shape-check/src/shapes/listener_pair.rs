// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! A listener added and removed through a method pair, or an interface named as a listener, in
//! AIDL where the project sends changes through a flow.

use std::path::{Component, Path};

use aidl_parser::ast::{Interface, InterfaceElement, Item, Method, Range};
use aidl_parser::traverse::walk_items;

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
    let mut hits = Vec::new();
    walk_items(&aidl, |item, enclosing| {
        if let Some(interface) = item.as_interface() {
            hits.extend(find_in_interface(interface, enclosing));
        }
    });
    Ok(hits)
}

/// The hits in `interface`, which is nested in the `enclosing` items, outermost first.
fn find_in_interface(interface: &Interface, enclosing: &[&Item]) -> Vec<Hit> {
    let name_without_prefix = interface.name.strip_prefix('I');
    let subject = subject_of(interface);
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
    // A listener named only by its kind, such as `ICallback` nested in `IFoo`, listens to the
    // interface that encloses it.
    let enclosing_subject = enclosing
        .iter()
        .rev()
        .find_map(|item| item.as_interface())
        .map(subject_of);
    let listener_interface = name_without_prefix
        .and_then(strip_listener_kind)
        .map(|listened| Hit {
            declaration: Declaration {
                kind: DeclarationKind::Interface,
                name: qualified_name(&interface.name, enclosing),
                line: line_of(&interface.symbol_range),
            },
            other_declarations: Vec::new(),
            fits: fitting_collect_declaration(
                Some(listened)
                    .filter(|listened| !listened.is_empty())
                    .or(enclosing_subject)
                    .unwrap_or(listened),
            ),
        });
    pairs.chain(listener_interface).collect()
}

/// The interface name without its `I` prefix, such as `Foo` in `IFoo`.
fn subject_of(interface: &Interface) -> &str {
    interface
        .name
        .strip_prefix('I')
        .unwrap_or(&interface.name)
}

/// `name` behind the names of the `enclosing` items, such as `IFoo.ICallback`.
fn qualified_name(name: &str, enclosing: &[&Item]) -> String {
    enclosing
        .iter()
        .map(|item| item.get_name())
        .chain([name])
        .collect::<Vec<_>>()
        .join(".")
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
