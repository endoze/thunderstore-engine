//! A package installed from a zip on disk, such as a mod author's own build or
//! a mod that is not on Thunderstore. r2modman calls this "Import local mod".

#![deny(missing_docs)]

use super::install_entry_reporting;
use super::modlist::{self, ProfileMod, SemVer};
use crate::ecosystem::Ecosystem;
use crate::error::{Error, NotAPackage, Result};
use crate::extract::extract_zip;
use crate::manifest::{MAX_MANIFEST_BYTES, Manifest};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

/// What a local zip's `manifest.json` and file name say about the package.
///
/// `#[non_exhaustive]`: fields may be added, so downstream code cannot
/// construct or exhaustively destructure this directly.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LocalPackage {
  /// The `Owner-Name` identifier the package installs under.
  pub full_name: String,
  /// The author: the first part of a Thunderstore download name such as
  /// `Owner-Name-1.0.0.zip`, otherwise [`LOCAL_OWNER`].
  pub owner: String,
  /// The manifest's `name`.
  pub name: String,
  /// The manifest's `version_number`.
  pub version: String,
  /// The manifest's `description`, empty when it has none.
  pub description: String,
  /// The manifest's `website_url`, empty when it has none.
  pub website_url: String,
  /// The manifest's dependencies, as `Owner-Name-Version` strings.
  pub dependencies: Vec<String>,
}

/// The author given to a local package whose file name does not name one.
pub const LOCAL_OWNER: &str = "Local";

/// Reads the package a zip holds, without extracting or installing it.
///
/// The author comes from the file name when it is the Thunderstore download
/// name for this manifest (`Owner-Name-Version.zip`), and is [`LOCAL_OWNER`]
/// otherwise.
///
/// ```no_run
/// use thunderstore_engine::profile::local;
///
/// let package = local::read("Owner-Mod-1.0.0.zip".as_ref())?;
///
/// assert_eq!(package.full_name, "Owner-Mod");
/// # Ok::<(), thunderstore_engine::Error>(())
/// ```
///
/// # Errors
///
/// - [`Error::Io`] or [`Error::Archive`] if the file cannot be opened as a zip.
/// - [`Error::NotAPackage`] if it has no `manifest.json`, or the manifest's
///   name or version is one Thunderstore would refuse.
/// - [`Error::ManifestParse`] if its `manifest.json` is not valid JSON.
/// - [`Error::SizeLimitExceeded`] if its `manifest.json` is larger than
///   8 MiB.
pub fn read(archive: &Path) -> Result<LocalPackage> {
  let manifest = read_manifest(archive)?;

  if !is_identifier(&manifest.name) {
    return Err(Error::NotAPackage(NotAPackage::InvalidName(manifest.name)));
  }

  if !is_version(&manifest.version_number) {
    return Err(Error::NotAPackage(NotAPackage::InvalidVersion(
      manifest.version_number,
    )));
  }

  let file_name = archive
    .file_name()
    .and_then(|name| name.to_str())
    .unwrap_or_default();
  let owner = owner_from_file_name(file_name, &manifest.name, &manifest.version_number)
    .filter(|owner| is_identifier(owner))
    .unwrap_or(LOCAL_OWNER)
    .to_string();

  Ok(LocalPackage {
    full_name: format!("{owner}-{}", manifest.name),
    owner,
    name: manifest.name,
    version: manifest.version_number,
    description: manifest.description,
    website_url: manifest.website_url.unwrap_or_default(),
    dependencies: manifest.dependencies,
  })
}

/// Installs the package a zip holds into `target_dir`, with the same install
/// rules as a package from Thunderstore, and records it in `mods.yml` as
/// [`local`](super::modlist::ProfileMod::local). Its dependencies are not
/// installed.
///
/// The zip is extracted to `<cache_base>/<game>/local/<Owner-Name>/<version>`,
/// apart from the download cache, so the Thunderstore copy of the same version
/// never mixes with it and clearing the download cache keeps it. It is always
/// extracted afresh, so a rebuilt zip that kept its version number still
/// replaces the installed files. If the install fails, the earlier copy is put
/// back, since the installed version restores its files from it.
///
/// A package whose manifest name matches a local package the profile already
/// has takes that package's author, so a zip saved under another file name
/// replaces it rather than installing beside it.
///
/// # Errors
///
/// Everything [`read`] returns, checked before the profile is touched, and any
/// failure to extract or install the package.
pub fn install_in(
  target_dir: &Path,
  cache_base: &Path,
  eco: &Ecosystem,
  game: &str,
  archive: &Path,
  installed_at_time: u64,
) -> Result<LocalPackage> {
  let package = with_recorded_owner(read(archive)?, &modlist::read(target_dir)?);

  eco.require_profile(game)?;

  let dir = cache_base
    .join(game)
    .join("local")
    .join(&package.full_name)
    .join(&package.version);
  let staging = dir.with_file_name(format!(".{}-local", package.version));
  let previous = dir.with_file_name(format!(".{}-previous", package.version));

  extract_beside(archive, &staging, &dir, &previous)?;

  let installed = install_entry_reporting(
    target_dir,
    eco,
    game,
    entry(&package, installed_at_time),
    &dir,
    Some(archive),
    &mut |_, _| {},
  );

  // Cleanup and restore errors are ignored so the caller sees why the install
  // failed; a leftover folder is cleared by the next install.
  match installed {
    Ok(()) => {
      let _ = remove_dir_if_present(&previous);

      Ok(package)
    }
    Err(err) => {
      let _ = remove_dir_if_present(&dir);
      let _ = rename_if_present(&previous, &dir);

      Err(err)
    }
  }
}

/// `package` under the author of the local package the profile already
/// records for its manifest name, if there is one.
fn with_recorded_owner(mut package: LocalPackage, recorded: &[ProfileMod]) -> LocalPackage {
  let owner = recorded.iter().find_map(|mod_entry| {
    (mod_entry.local
      && mod_entry.display_name == package.name
      && is_identifier(&mod_entry.author_name)
      && mod_entry.name == format!("{}-{}", mod_entry.author_name, package.name))
    .then_some(&mod_entry.author_name)
  });

  if let Some(owner) = owner {
    package.full_name = format!("{owner}-{}", package.name);
    package.owner = owner.clone();
  }

  package
}

/// Extracts `archive` to `dir` by way of `staging`, moving any copy already
/// there to `previous`, so a failed extraction leaves the earlier copy where it
/// was.
fn extract_beside(archive: &Path, staging: &Path, dir: &Path, previous: &Path) -> Result<()> {
  remove_dir_if_present(staging)?;

  if let Err(err) = extract_zip(archive, staging) {
    let _ = remove_dir_if_present(staging);

    return Err(err);
  }

  remove_dir_if_present(previous)?;
  rename_if_present(dir, previous)?;

  if let Err(err) = fs::rename(staging, dir) {
    let _ = rename_if_present(previous, dir);

    return Err(err.into());
  }

  Ok(())
}

fn remove_dir_if_present(dir: &Path) -> Result<()> {
  match fs::remove_dir_all(dir) {
    Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
    _ => Ok(()),
  }
}

fn rename_if_present(from: &Path, to: &Path) -> Result<()> {
  match fs::rename(from, to) {
    Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
    _ => Ok(()),
  }
}

/// The `mods.yml` entry for a local package, with the defaults
/// [`mod_entry_from_version`](super::mod_entry_from_version) uses.
fn entry(package: &LocalPackage, installed_at_time: u64) -> ProfileMod {
  ProfileMod {
    manifest_version: 1,
    name: package.full_name.clone(),
    author_name: package.owner.clone(),
    website_url: package.website_url.clone(),
    display_name: package.name.clone(),
    description: package.description.clone(),
    game_version: "0".to_string(),
    network_mode: "both".to_string(),
    package_type: "other".to_string(),
    install_mode: "managed".to_string(),
    installed_at_time,
    loaders: Vec::new(),
    dependencies: package.dependencies.clone(),
    incompatibilities: Vec::new(),
    optional_dependencies: Vec::new(),
    version_number: SemVer::parse(&package.version),
    enabled: true,
    icon: String::new(),
    online_source: false,
    trusted_package: false,
    local: true,
  }
}

fn read_manifest(archive: &Path) -> Result<Manifest> {
  let mut zip = zip::ZipArchive::new(File::open(archive)?).map_err(Error::archive)?;
  let entry = zip.by_name("manifest.json").map_err(|err| match err {
    zip::result::ZipError::FileNotFound => Error::NotAPackage(NotAPackage::NoManifest),
    err => Error::archive(err),
  })?;
  let mut bytes = Vec::new();

  entry
    .take(MAX_MANIFEST_BYTES + 1)
    .read_to_end(&mut bytes)
    .map_err(|e| Error::ManifestParse(format!("Failed to read manifest file: {e}")))?;

  if bytes.len() as u64 > MAX_MANIFEST_BYTES {
    return Err(Error::SizeLimitExceeded {
      context: "manifest.json".to_string(),
      limit: MAX_MANIFEST_BYTES,
      actual: None,
    });
  }

  let content = String::from_utf8(bytes)
    .map_err(|e| Error::ManifestParse(format!("Failed to read manifest file: {e}")))?;

  Manifest::parse(&content)
}

/// Whether `s` is a name or author Thunderstore accepts. It is also what keeps
/// a name from leaving the local folder when it becomes a path segment.
fn is_identifier(s: &str) -> bool {
  !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `s` is `major.minor.patch` exactly as `mods.yml` records it, so the
/// version installed, recorded, and used as a folder name is the same one.
fn is_version(s: &str) -> bool {
  SemVer::parse(s).to_string() == s
}

/// The `Owner` of `Owner-<name>-<version>.zip`, when `file_name` has that form.
fn owner_from_file_name<'a>(file_name: &'a str, name: &str, version: &str) -> Option<&'a str> {
  file_name
    .strip_suffix(".zip")?
    .strip_suffix(version)?
    .strip_suffix('-')?
    .strip_suffix(name)?
    .strip_suffix('-')
}
