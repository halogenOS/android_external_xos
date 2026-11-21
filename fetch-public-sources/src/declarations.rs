// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The public sources that the `Android.bp` files of the tree declare, read as Soong reads them
//! (`build/soong/android/public_source.go`): `public_source` modules, the `default_public_source`
//! of a package, `public_source_file` modules and the `public_source` property of a prebuilt
//! module. A delta file can be the one file of a `filegroup` of another namespace, named
//! `//<namespace>:<name>`, so the vendor files of a device can keep the deltas of our edits in its
//! device tree. A declaration lists the fixups that extract-utils makes on a file in `fixups`, in
//! order, each one of `replace_needed: [from, to]`, `add_needed: library`, `set_soname: soname`,
//! `binary_regex_replace: [pattern, replacement]`, `regex_replace: [pattern, replacement]` and
//! `add_line_if_missing: line`.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use android_bp::{BluePrint, Module, Value};
use blob_fixups::{Fixup, RegexReplacement, TextRegexReplacement};

use crate::digest::Sha256Digest;
use crate::error::{DeclarationError, DeclarationFault, PropertyFault};

const BLUEPRINT_FILE: &str = "Android.bp";

/// The properties of a prebuilt module that name its prebuilt file, one of which is next to its
/// `public_source` property.
const PREBUILT_FILE_PROPERTIES: [&str; 4] = ["srcs", "src", "apk", "jars"];

/// The module types that declare public sources, and those that a delta file is found through.
/// Every other module can have the `public_source` property of a prebuilt module.
enum ModuleType {
    PublicSource,
    PublicSourceFile,
    Package,
    SoongNamespace,
    Filegroup,
    Other,
}

impl ModuleType {
    /// Whether the module applies to every other module of its file, wherever the file declares
    /// it.
    fn applies_to_file(&self) -> bool {
        matches!(self, Self::Package | Self::SoongNamespace)
    }
}

impl FromStr for ModuleType {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(match text {
            "public_source" => Self::PublicSource,
            "public_source_file" => Self::PublicSourceFile,
            "package" => Self::Package,
            "soong_namespace" => Self::SoongNamespace,
            "filegroup" => Self::Filegroup,
            _ => Self::Other,
        })
    }
}

/// A module of a namespace, as Soong names it from another namespace: `//<namespace>:<name>`,
/// with the directory of the namespace relative to the top of the tree, where the tool runs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ModuleReference {
    namespace: PathBuf,
    name: String,
}

impl ModuleReference {
    const PREFIX: &str = "//";

    /// The reference that `text` spells, which starts with `//`.
    fn parse(text: &str) -> Option<Self> {
        let (namespace, name) = text.strip_prefix(Self::PREFIX)?.split_once(':')?;
        Some(Self {
            namespace: PathBuf::from(namespace),
            name: name.to_owned(),
        })
    }
}

impl fmt::Display for ModuleReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}:{}",
            Self::PREFIX,
            self.namespace.display(),
            self.name
        )
    }
}

/// Where the `delta` property of a declaration finds the delta file.
enum DeltaLocation {
    /// A file, relative to the directory of the declaration.
    File(PathBuf),
    /// The one file of a filegroup.
    Filegroup(ModuleReference),
}

/// A declared file whose delta file is the one file of a filegroup, which may be in a directory
/// read later.
struct FilegroupDelta {
    blueprint: PathBuf,
    tree: PathBuf,
    filegroup: ModuleReference,
}

/// Where a public source is fetched from.
pub(crate) enum SourceLocation {
    /// A git repository at a commit.
    Git { url: String, commit: String },
    /// The parts, in order, of a 7z archive of partition images, each named `<partition>.img`.
    ImageArchive { parts: Vec<ArchivePart> },
    /// The full OTA package of the phone maker.
    OtaPackage,
}

pub(crate) struct ArchivePart {
    pub(crate) url: String,
    pub(crate) sha256: Sha256Digest,
    pub(crate) size: u64,
}

/// A file of the tree whose public copy a declaration names.
pub(crate) struct DeclaredFile {
    /// The file in the tree.
    pub(crate) tree: PathBuf,
    /// The name of the public source.
    pub(crate) source: String,
    /// The path of the file inside the public source.
    pub(crate) path: String,
    pub(crate) sha256: Option<Sha256Digest>,
    pub(crate) size: Option<u64>,
    /// The fixups of extract-utils, made in order on the public copy before the delta.
    pub(crate) fixups: Vec<Fixup>,
    /// The delta file of our edit, which makes the file in the tree from the public copy with its
    /// fixups made.
    pub(crate) delta: Option<PathBuf>,
}

impl DeclaredFile {
    /// Whether the file in the tree is its public copy as it is, without fixups or a delta.
    pub(crate) fn is_unchanged_copy(&self) -> bool {
        self.fixups.is_empty() && self.delta.is_none()
    }
}

/// A package whose prebuilt files are found at their path in the package in a public source.
pub(crate) struct DefaultSource {
    pub(crate) dir: PathBuf,
    pub(crate) source: String,
}

/// Every declaration in the Android.bp files below some directories.
#[derive(Default)]
pub(crate) struct Declarations {
    pub(crate) sources: BTreeMap<String, SourceLocation>,
    pub(crate) files: BTreeMap<PathBuf, DeclaredFile>,
    pub(crate) packages: Vec<DefaultSource>,
    /// The directories of the namespaces.
    namespaces: Vec<PathBuf>,
    /// The files of each filegroup of a namespace, unknown where its `srcs` is no list of strings.
    filegroups: BTreeMap<ModuleReference, Option<Vec<PathBuf>>>,
    filegroup_deltas: Vec<FilegroupDelta>,
}

impl Declarations {
    /// Read the Android.bp files in `dirs` and every directory below them.
    pub(crate) fn read(dirs: &[PathBuf]) -> Result<Self, DeclarationError> {
        let mut declarations = Self::default();
        for dir in dirs {
            declarations.read_dir(dir)?;
        }
        declarations.find_filegroup_deltas()?;
        Ok(declarations)
    }

    /// Set the delta file of every declared file whose delta is the one file of a filegroup.
    fn find_filegroup_deltas(&mut self) -> Result<(), DeclarationError> {
        for delta in std::mem::take(&mut self.filegroup_deltas) {
            let file = match self.filegroups.get(&delta.filegroup) {
                Some(Some(files)) => match files.as_slice() {
                    [file] => Ok(file.clone()),
                    _ => Err(DeclarationFault::FilegroupNotOneFile(delta.filegroup)),
                },
                Some(None) => Err(DeclarationFault::FilegroupNotOneFile(delta.filegroup)),
                None => Err(DeclarationFault::UnknownFilegroup(delta.filegroup)),
            }
            .map_err(|fault| DeclarationError {
                file: delta.blueprint,
                fault,
            })?;
            if let Some(declared) = self.files.get_mut(&delta.tree) {
                declared.delta = Some(file);
            }
        }
        Ok(())
    }

    fn read_dir(&mut self, dir: &Path) -> Result<(), DeclarationError> {
        let unreadable = |source| DeclarationError {
            file: dir.to_owned(),
            fault: DeclarationFault::Unreadable(source),
        };
        let mut entries = fs::read_dir(dir)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(unreadable)?;
        entries.sort_by_key(fs::DirEntry::file_name);
        // A package is read before the directories below it, which its default source covers.
        entries.sort_by_key(|entry| entry.file_name() != BLUEPRINT_FILE);
        for entry in entries {
            let kind = entry.file_type().map_err(unreadable)?;
            if kind.is_dir() && entry.file_name() != ".git" {
                self.read_dir(&entry.path())?;
            } else if kind.is_file() && entry.file_name() == BLUEPRINT_FILE {
                self.read_file(dir, &entry.path())?;
            }
        }
        Ok(())
    }

    fn read_file(&mut self, dir: &Path, file: &Path) -> Result<(), DeclarationError> {
        let fault = |fault| DeclarationError {
            file: file.to_owned(),
            fault,
        };
        let text = fs::read_to_string(file)
            .map_err(|source| fault(DeclarationFault::Unreadable(source)))?;
        let blueprint = BluePrint::parse(&text)
            .map_err(|message| fault(DeclarationFault::Unparsable(message)))?;
        let (file_wide, modules): (Vec<&Module>, Vec<&Module>) =
            blueprint.modules.iter().partition(|module| {
                module
                    .typ
                    .parse()
                    .is_ok_and(|typ: ModuleType| typ.applies_to_file())
            });
        for module in file_wide.into_iter().chain(modules) {
            self.read_module(dir, module).map_err(fault)?;
        }
        Ok(())
    }

    fn read_module(&mut self, dir: &Path, module: &Module) -> Result<(), DeclarationFault> {
        let properties = Properties(&module.entries);
        let Ok(module_type) = module.typ.parse();
        match module_type {
            ModuleType::PublicSource => {
                let name = properties.required_string("name")?;
                let location = properties.location()?;
                match self.sources.entry(name.to_owned()) {
                    Entry::Vacant(entry) => {
                        let _added = entry.insert(location);
                        Ok(())
                    }
                    Entry::Occupied(_) => Err(DeclarationFault::DuplicateSource(name.to_owned())),
                }
            }
            ModuleType::PublicSourceFile => {
                let tree = dir.join(properties.required_string("src")?);
                let file = properties.declared_file(tree, None)?;
                self.add_file(dir, file, properties.delta(dir)?)
            }
            ModuleType::Package => {
                if let Some(source) = properties.string("default_public_source")? {
                    self.packages.push(DefaultSource {
                        dir: dir.to_owned(),
                        source: source.to_owned(),
                    });
                }
                Ok(())
            }
            ModuleType::SoongNamespace => {
                self.namespaces.push(dir.to_owned());
                Ok(())
            }
            ModuleType::Filegroup => self.read_filegroup(dir, properties),
            ModuleType::Other => self.read_prebuilt_properties(dir, properties),
        }
    }

    /// Record the files of a filegroup of a namespace. A filegroup outside every namespace has no
    /// name that another namespace can use.
    fn read_filegroup(
        &mut self,
        dir: &Path,
        properties: Properties<'_>,
    ) -> Result<(), DeclarationFault> {
        let Some(namespace) = self.namespace_of(dir) else {
            return Ok(());
        };
        let filegroup = ModuleReference {
            namespace: namespace.to_owned(),
            name: properties.required_string("name")?.to_owned(),
        };
        let files = match properties.value("srcs") {
            Some(Value::Array(srcs)) => srcs
                .iter()
                .map(|src| match src {
                    Value::String(src) => Some(dir.join(src)),
                    _ => None,
                })
                .collect(),
            _ => None,
        };
        match self.filegroups.entry(filegroup) {
            Entry::Vacant(entry) => {
                let _added = entry.insert(files);
                Ok(())
            }
            Entry::Occupied(entry) => {
                Err(DeclarationFault::DuplicateFilegroup(entry.key().clone()))
            }
        }
    }

    /// The directory of the namespace of `dir`: the closest at or above it, as Soong finds it.
    fn namespace_of(&self, dir: &Path) -> Option<&Path> {
        self.namespaces
            .iter()
            .filter(|namespace| dir.starts_with(namespace))
            .max_by_key(|namespace| namespace.components().count())
            .map(PathBuf::as_path)
    }

    /// Read the `public_source` property in `properties` and in the maps nested in them, such as
    /// the variants of an architecture, each next to the prebuilt file it applies to.
    fn read_prebuilt_properties(
        &mut self,
        dir: &Path,
        properties: Properties<'_>,
    ) -> Result<(), DeclarationFault> {
        if let Some(public_source) = properties.map("public_source")? {
            let tree = dir.join(properties.prebuilt_file()?);
            let default_source = self.default_source_of(dir).map(str::to_owned);
            let file = public_source.declared_file(tree, default_source.as_deref())?;
            self.add_file(dir, file, public_source.delta(dir)?)?;
        }
        for value in properties.0.values() {
            if let Value::Map(nested) = value {
                self.read_prebuilt_properties(dir, Properties(nested))?;
            }
        }
        Ok(())
    }

    /// The `default_public_source` of the closest package at or above `dir`, as Soong finds it.
    fn default_source_of(&self, dir: &Path) -> Option<&str> {
        self.packages
            .iter()
            .filter(|package| dir.starts_with(&package.dir))
            .max_by_key(|package| package.dir.components().count())
            .map(|package| package.source.as_str())
    }

    /// Add `file`, declared in `dir`, with the delta file at `delta`.
    fn add_file(
        &mut self,
        dir: &Path,
        file: DeclaredFile,
        delta: Option<DeltaLocation>,
    ) -> Result<(), DeclarationFault> {
        let file = match delta {
            Some(DeltaLocation::File(delta)) => DeclaredFile {
                delta: Some(delta),
                ..file
            },
            Some(DeltaLocation::Filegroup(filegroup)) => {
                self.filegroup_deltas.push(FilegroupDelta {
                    blueprint: dir.join(BLUEPRINT_FILE),
                    tree: file.tree.clone(),
                    filegroup,
                });
                file
            }
            None => file,
        };
        match self.files.entry(file.tree.clone()) {
            Entry::Vacant(entry) => {
                let _added = entry.insert(file);
                Ok(())
            }
            Entry::Occupied(entry) => Err(DeclarationFault::DuplicateFile(entry.key().clone())),
        }
    }
}

/// The properties of a module, or of a map inside one.
#[derive(Clone, Copy)]
struct Properties<'a>(&'a HashMap<String, Value>);

impl<'a> Properties<'a> {
    fn value(self, name: &str) -> Option<&'a Value> {
        self.0.get(name)
    }

    fn string(self, name: &str) -> Result<Option<&'a str>, DeclarationFault> {
        match self.value(name) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(property_fault(name, PropertyFault::NotString)),
        }
    }

    fn required_string(self, name: &str) -> Result<&'a str, DeclarationFault> {
        self.string(name)?
            .ok_or_else(|| property_fault(name, PropertyFault::Missing))
    }

    fn sha256(self, name: &str) -> Result<Option<Sha256Digest>, DeclarationFault> {
        self.string(name)?
            .map(|text| {
                text.parse()
                    .map_err(|_| property_fault(name, PropertyFault::NotSha256))
            })
            .transpose()
    }

    fn size(self, name: &str) -> Result<Option<u64>, DeclarationFault> {
        match self.value(name) {
            None => Ok(None),
            Some(Value::Integer(size)) => u64::try_from(*size)
                .map(Some)
                .map_err(|_| property_fault(name, PropertyFault::NotSize)),
            Some(_) => Err(property_fault(name, PropertyFault::NotSize)),
        }
    }

    fn map(self, name: &str) -> Result<Option<Properties<'a>>, DeclarationFault> {
        match self.value(name) {
            None => Ok(None),
            Some(Value::Map(map)) => Ok(Some(Properties(map))),
            Some(_) => Err(property_fault(name, PropertyFault::NotMap)),
        }
    }

    /// The location that the properties of a `public_source` module declare.
    fn location(self) -> Result<SourceLocation, DeclarationFault> {
        if let Some(url) = self.string("git")? {
            return Ok(SourceLocation::Git {
                url: url.to_owned(),
                commit: self.required_string("commit")?.to_owned(),
            });
        }
        if self.string("archive")?.is_some() {
            return Ok(SourceLocation::OtaPackage);
        }
        let name = "image_archive_parts";
        let Some(Value::Array(parts)) = self.value(name) else {
            return Err(DeclarationFault::NoLocation);
        };
        if parts.is_empty() {
            return Err(property_fault(name, PropertyFault::Missing));
        }
        let parts = parts
            .iter()
            .map(|part| match part {
                Value::Map(map) => Properties(map).archive_part(),
                _ => Err(property_fault(name, PropertyFault::NotMap)),
            })
            .collect::<Result<_, _>>()?;
        Ok(SourceLocation::ImageArchive { parts })
    }

    fn archive_part(self) -> Result<ArchivePart, DeclarationFault> {
        Ok(ArchivePart {
            url: self.required_string("url")?.to_owned(),
            sha256: self
                .sha256("sha256")?
                .ok_or_else(|| property_fault("sha256", PropertyFault::Missing))?,
            size: self
                .size("size")?
                .ok_or_else(|| property_fault("size", PropertyFault::Missing))?,
        })
    }

    /// Where the `delta` property finds the delta file of a declaration in `dir`.
    fn delta(self, dir: &Path) -> Result<Option<DeltaLocation>, DeclarationFault> {
        let Some(delta) = self.string("delta")? else {
            return Ok(None);
        };
        if !delta.starts_with(ModuleReference::PREFIX) {
            return Ok(Some(DeltaLocation::File(dir.join(delta))));
        }
        ModuleReference::parse(delta)
            .map(|filegroup| Some(DeltaLocation::Filegroup(filegroup)))
            .ok_or_else(|| property_fault("delta", PropertyFault::NotModuleReference))
    }

    /// The file `tree` of the tree as these properties declare its public copy, without its delta
    /// file. A file without `from` is found in `default_source`.
    fn declared_file(
        self,
        tree: PathBuf,
        default_source: Option<&str>,
    ) -> Result<DeclaredFile, DeclarationFault> {
        let source = self
            .string("from")?
            .or(default_source)
            .ok_or_else(|| property_fault("from", PropertyFault::Missing))?;
        Ok(DeclaredFile {
            tree,
            source: source.to_owned(),
            path: self.required_string("path")?.to_owned(),
            sha256: self.sha256("sha256")?,
            size: self.size("size")?,
            fixups: self.fixups()?,
            delta: None,
        })
    }

    /// The fixups that the `fixups` property lists, in order.
    fn fixups(self) -> Result<Vec<Fixup>, DeclarationFault> {
        let name = "fixups";
        let not_fixups = || property_fault(name, PropertyFault::NotFixups);
        match self.value(name) {
            None => Ok(Vec::new()),
            Some(Value::Array(fixups)) => fixups
                .iter()
                .map(|fixup| match fixup {
                    Value::Map(map) => Properties(map).fixup().ok_or_else(not_fixups),
                    _ => Err(not_fixups()),
                })
                .collect(),
            Some(_) => Err(not_fixups()),
        }
    }

    /// The fixup that these properties are, `None` where they are not exactly one of
    /// `replace_needed: [from, to]`, `add_needed: library`, `set_soname: soname`,
    /// `binary_regex_replace: [pattern, replacement]`, `regex_replace: [pattern, replacement]` and
    /// `add_line_if_missing: line` with names, patterns and a line that blob-fixups reads.
    fn fixup(self) -> Option<Fixup> {
        let mut properties = self.0.iter();
        let (Some((edit, value)), None) = (properties.next(), properties.next()) else {
            return None;
        };
        match (edit.as_str(), value) {
            ("replace_needed", Value::Array(names)) => match names.as_slice() {
                [Value::String(from), Value::String(to)] => Some(Fixup::ReplaceNeeded {
                    from: from.parse().ok()?,
                    to: to.parse().ok()?,
                }),
                _ => None,
            },
            ("add_needed", Value::String(library)) => Some(Fixup::AddNeeded {
                library: library.parse().ok()?,
            }),
            ("set_soname", Value::String(soname)) => Some(Fixup::SetSoname {
                soname: soname.parse().ok()?,
            }),
            ("binary_regex_replace", Value::Array(texts)) => match texts.as_slice() {
                [Value::String(pattern), Value::String(replacement)] => {
                    RegexReplacement::new(pattern, replacement)
                        .ok()
                        .map(Fixup::BinaryRegexReplace)
                }
                _ => None,
            },
            ("regex_replace", Value::Array(texts)) => match texts.as_slice() {
                [Value::String(pattern), Value::String(replacement)] => {
                    TextRegexReplacement::new(pattern, replacement)
                        .ok()
                        .map(Fixup::RegexReplace)
                }
                _ => None,
            },
            ("add_line_if_missing", Value::String(line)) => Some(Fixup::AddLineIfMissing {
                line: line.parse().ok()?,
            }),
            _ => None,
        }
    }

    /// The one prebuilt file that the properties name.
    fn prebuilt_file(self) -> Result<&'a str, DeclarationFault> {
        let mut named = PREBUILT_FILE_PROPERTIES
            .into_iter()
            .filter_map(|name| Some((name, self.value(name)?)));
        let (name, value) = named.next().ok_or(DeclarationFault::NoPrebuiltFile)?;
        if named.next().is_some() {
            return Err(DeclarationFault::SeveralPrebuiltFiles);
        }
        match value {
            Value::String(file) => Ok(file),
            Value::Array(files) => match files.as_slice() {
                [Value::String(file)] => Ok(file),
                _ => Err(DeclarationFault::SeveralPrebuiltFiles),
            },
            _ => Err(property_fault(name, PropertyFault::NotString)),
        }
    }
}

fn property_fault(property: &str, fault: PropertyFault) -> DeclarationFault {
    DeclarationFault::Property {
        property: property.to_owned(),
        fault,
    }
}
