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
//! The `default_public_source_dirs` of a package limit its default source to the files in them.
//! A property that the tool reads cannot be a `select()`, whose value depends on the configuration
//! of the build. Every other property can.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use android_bp::{BluePrint, Module, Value};
use blob_fixups::{Fixup, RegexReplacement, TextRegexReplacement};

use crate::digest::Sha256Digest;
use crate::error::{DeclarationError, DeclarationFault, PropertyFault};

const BLUEPRINT_FILE: &str = "Android.bp";

/// The properties of a prebuilt module that name its prebuilt file, one of which is next to its
/// `public_source` property.
const PREBUILT_FILE_PROPERTIES: [&str; 4] = ["srcs", "src", "apk", "jars"];

/// The property of a filegroup that lists its files.
const FILEGROUP_FILES: &str = "srcs";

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

/// A filegroup of a namespace, declared in the Android.bp file `blueprint`, with the files that its
/// `srcs` lists.
struct Filegroup {
    blueprint: PathBuf,
    srcs: Result<Vec<PathBuf>, PropertyFault>,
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
    OtaPackage { package: ArchivePart },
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
    pub(crate) coverage: Coverage,
}

/// The files of a package that its default source covers, as Soong decides it.
pub(crate) enum Coverage {
    /// Every file, where the package sets no `default_public_source_dirs`.
    WholePackage,
    /// The files in the `default_public_source_dirs` of the package, at least one.
    Directories(Vec<PackageDirectory>),
}

impl Coverage {
    /// Whether the default source covers the file at `path` in the package.
    pub(crate) fn covers(&self, path: &Path) -> bool {
        match self {
            Self::WholePackage => true,
            Self::Directories(dirs) => dirs.iter().any(|dir| dir.contains(path)),
        }
    }
}

/// A directory below a package, relative to it, as Soong accepts it in
/// `default_public_source_dirs`: names joined by single slashes, none of them `.` or `..`, and
/// without white space.
pub(crate) struct PackageDirectory(PathBuf);

impl PackageDirectory {
    fn parse(text: &str) -> Option<Self> {
        let path = Path::new(text);
        let names: Vec<&str> = path
            .components()
            .map(|component| match component {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect::<Option<_>>()?;
        let is_directory =
            !names.is_empty() && names.join("/") == text && !text.chars().any(char::is_whitespace);
        is_directory.then(|| Self(path.to_owned()))
    }

    /// Whether the file at `path` in the package is inside the directory.
    fn contains(&self, path: &Path) -> bool {
        path.strip_prefix(&self.0)
            .is_ok_and(|rest| !rest.as_os_str().is_empty())
    }
}

/// Every declaration in the Android.bp files below some directories.
#[derive(Default)]
pub(crate) struct Declarations {
    pub(crate) sources: BTreeMap<String, SourceLocation>,
    pub(crate) files: BTreeMap<PathBuf, DeclaredFile>,
    pub(crate) packages: Vec<DefaultSource>,
    /// The directories of the namespaces.
    namespaces: Vec<PathBuf>,
    filegroups: BTreeMap<ModuleReference, Filegroup>,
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
            let file = self.filegroup_file(&delta)?;
            if let Some(declared) = self.files.get_mut(&delta.tree) {
                declared.delta = Some(file);
            }
        }
        Ok(())
    }

    /// The one file of the filegroup that `delta` names.
    fn filegroup_file(&self, delta: &FilegroupDelta) -> Result<PathBuf, DeclarationError> {
        let at_delta = |fault| DeclarationError {
            file: delta.blueprint.clone(),
            fault,
        };
        let filegroup = self
            .filegroups
            .get(&delta.filegroup)
            .ok_or_else(|| at_delta(DeclarationFault::UnknownFilegroup(delta.filegroup.clone())))?;
        let files = filegroup.srcs.as_ref().map_err(|fault| DeclarationError {
            file: filegroup.blueprint.clone(),
            fault: property_fault(FILEGROUP_FILES, *fault),
        })?;
        match files.as_slice() {
            [file] => Ok(file.clone()),
            _ => Err(at_delta(DeclarationFault::FilegroupNotOneFile(
                delta.filegroup.clone(),
            ))),
        }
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
                        coverage: properties.coverage("default_public_source_dirs")?,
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
        let srcs = properties.raw_strings(FILEGROUP_FILES).map(|srcs| {
            srcs.into_iter()
                .flatten()
                .map(|src| dir.join(src))
                .collect()
        });
        match self.filegroups.entry(filegroup) {
            Entry::Vacant(entry) => {
                let _added = entry.insert(Filegroup {
                    blueprint: dir.join(BLUEPRINT_FILE),
                    srcs,
                });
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
    fn value(self, name: &str) -> Result<Option<&'a Value>, DeclarationFault> {
        self.0
            .get(name)
            .map(|value| unconfigured(value).map_err(|fault| property_fault(name, fault)))
            .transpose()
    }

    fn string(self, name: &str) -> Result<Option<&'a str>, DeclarationFault> {
        match self.value(name)? {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(property_fault(name, PropertyFault::NotString)),
        }
    }

    fn strings(self, name: &str) -> Result<Option<Vec<&'a str>>, DeclarationFault> {
        self.raw_strings(name)
            .map_err(|fault| property_fault(name, fault))
    }

    /// The strings that the list `name` has, `None` where it is not set. Fails with the fault of
    /// the value alone, for a caller that reports it later.
    fn raw_strings(self, name: &str) -> Result<Option<Vec<&'a str>>, PropertyFault> {
        self.0
            .get(name)
            .map(|value| unconfigured(value).and_then(string_list))
            .transpose()
    }

    /// The files of the package that `name`, its `default_public_source_dirs`, limits the default
    /// source to.
    fn coverage(self, name: &str) -> Result<Coverage, DeclarationFault> {
        let Some(dirs) = self.strings(name)? else {
            return Ok(Coverage::WholePackage);
        };
        if dirs.is_empty() {
            return Err(property_fault(name, PropertyFault::NoDirectory));
        }
        dirs.into_iter()
            .map(|dir| {
                PackageDirectory::parse(dir)
                    .ok_or_else(|| property_fault(name, PropertyFault::NotPackageDirectory))
            })
            .collect::<Result<_, _>>()
            .map(Coverage::Directories)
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
        match self.value(name)? {
            None => Ok(None),
            Some(Value::Integer(size)) => u64::try_from(*size)
                .map(Some)
                .map_err(|_| property_fault(name, PropertyFault::NotSize)),
            Some(_) => Err(property_fault(name, PropertyFault::NotSize)),
        }
    }

    fn map(self, name: &str) -> Result<Option<Properties<'a>>, DeclarationFault> {
        match self.value(name)? {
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
            return Ok(SourceLocation::OtaPackage {
                package: self.archive_part("archive")?,
            });
        }
        let name = "image_archive_parts";
        let Some(Value::Array(parts)) = self.value(name)? else {
            return Err(DeclarationFault::NoLocation);
        };
        if parts.is_empty() {
            return Err(property_fault(name, PropertyFault::Missing));
        }
        let parts = parts
            .iter()
            .map(|part| match part {
                Value::Map(map) => Properties(map).archive_part("url"),
                _ => Err(property_fault(name, PropertyFault::NotMap)),
            })
            .collect::<Result<_, _>>()?;
        Ok(SourceLocation::ImageArchive { parts })
    }

    /// The download whose URL is the property `url_property`, with its SHA-256 and size.
    fn archive_part(self, url_property: &str) -> Result<ArchivePart, DeclarationFault> {
        Ok(ArchivePart {
            url: self.required_string(url_property)?.to_owned(),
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
        match self.value(name)? {
            None => Ok(Vec::new()),
            Some(Value::Array(fixups)) => fixups
                .iter()
                .map(|fixup| match fixup {
                    Value::Map(map) => Properties(map)
                        .fixup()
                        .map_err(|fault| property_fault(name, fault)),
                    _ => Err(not_fixups()),
                })
                .collect(),
            Some(_) => Err(not_fixups()),
        }
    }

    /// The fixup that these properties are. Fails where they are not exactly one edit, or where
    /// the value of the edit is a `select()`.
    fn fixup(self) -> Result<Fixup, PropertyFault> {
        let mut properties = self.0.iter();
        let (Some((edit, value)), None) = (properties.next(), properties.next()) else {
            return Err(PropertyFault::NotFixups);
        };
        fixup_of(edit, unconfigured(value)?).ok_or(PropertyFault::NotFixups)
    }

    /// The one prebuilt file that the properties name.
    fn prebuilt_file(self) -> Result<&'a str, DeclarationFault> {
        let mut named = PREBUILT_FILE_PROPERTIES
            .into_iter()
            .filter(|name| self.0.contains_key(*name));
        let name = named.next().ok_or(DeclarationFault::NoPrebuiltFile)?;
        if named.next().is_some() {
            return Err(DeclarationFault::SeveralPrebuiltFiles);
        }
        match self.value(name)? {
            Some(Value::String(file)) => Ok(file),
            Some(Value::Array(files)) => match files.as_slice() {
                [Value::String(file)] => Ok(file),
                _ => Err(DeclarationFault::SeveralPrebuiltFiles),
            },
            _ => Err(property_fault(name, PropertyFault::NotString)),
        }
    }
}

/// The fixup that `edit` with `value` is, `None` where it is not one of
/// `replace_needed: [from, to]`, `add_needed: library`, `set_soname: soname`,
/// `binary_regex_replace: [pattern, replacement]`, `regex_replace: [pattern, replacement]` and
/// `add_line_if_missing: line` with names, patterns and a line that blob-fixups reads.
fn fixup_of(edit: &str, value: &Value) -> Option<Fixup> {
    match (edit, value) {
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

/// `value`, unless it is a `select()` or has one, whose value depends on the configuration of the
/// build.
fn unconfigured(value: &Value) -> Result<&Value, PropertyFault> {
    if is_select(value) {
        Err(PropertyFault::Select)
    } else {
        Ok(value)
    }
}

fn is_select(value: &Value) -> bool {
    match value {
        Value::Select(_) => true,
        Value::ConcatExpr(parts) => parts.iter().any(is_select),
        _ => false,
    }
}

fn string_list(value: &Value) -> Result<Vec<&str>, PropertyFault> {
    match value {
        Value::Array(values) => values
            .iter()
            .map(|value| match value {
                Value::String(text) => Ok(text.as_str()),
                _ => Err(PropertyFault::NotStringList),
            })
            .collect(),
        _ => Err(PropertyFault::NotStringList),
    }
}

fn property_fault(property: &str, fault: PropertyFault) -> DeclarationFault {
    DeclarationFault::Property {
        property: property.to_owned(),
        fault,
    }
}
