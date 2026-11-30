//! Reading and installing a mod from a zip on disk rather than from Thunderstore.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};
use thunderstore_engine::Error;
use thunderstore_engine::ecosystem::Ecosystem;
use thunderstore_engine::error::NotAPackage;
use thunderstore_engine::profile::modlist::ProfileMod;
use thunderstore_engine::profile::{self, local};
use thunderstore_engine::test_support::MockThunderstore;
use tokio::runtime::Runtime;
use zip::write::{FileOptions, ZipWriter};

fn zip_at(dir: &TempDir, file_name: &str, entries: &[(&str, &[u8])]) -> PathBuf {
  let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
  let options: FileOptions<'_, '_, ()> =
    FileOptions::default().compression_method(zip::CompressionMethod::Stored);

  for (name, body) in entries {
    zip.start_file(*name, options).unwrap();
    zip.write_all(body).unwrap();
  }

  let path = dir.path().join(file_name);

  std::fs::write(&path, zip.finish().unwrap().into_inner()).unwrap();

  path
}

fn mod_zip(dir: &TempDir, file_name: &str, manifest: &str) -> PathBuf {
  zip_at(
    dir,
    file_name,
    &[
      ("manifest.json", manifest.as_bytes()),
      ("plugins/Mod.dll", b"dll"),
    ],
  )
}

fn read(path: &Path) -> local::LocalPackage {
  local::read(path).unwrap()
}

#[test]
fn a_thunderstore_download_name_gives_the_author() {
  let dir = tempdir().unwrap();
  let archive = mod_zip(
    &dir,
    "Author-Mod-1.2.0.zip",
    r#"{"name":"Mod","version_number":"1.2.0","description":"A mod.","website_url":"https://example.com","dependencies":["Owner-ModA-1.0.0"]}"#,
  );

  let package = read(&archive);

  assert_eq!(package.full_name, "Author-Mod");
  assert_eq!(package.owner, "Author");
  assert_eq!(package.name, "Mod");
  assert_eq!(package.version, "1.2.0");
  assert_eq!(package.description, "A mod.");
  assert_eq!(package.website_url, "https://example.com");
  assert_eq!(package.dependencies, ["Owner-ModA-1.0.0"]);
}

#[test]
fn any_other_file_name_makes_the_author_local() {
  let dir = tempdir().unwrap();
  let manifest = r#"{"name":"Mod","version_number":"1.2.0"}"#;

  for file_name in [
    "my-build.zip",
    "Author-Mod-1.1.0.zip",
    "Author-Other-1.2.0.zip",
    "Mod-1.2.0.zip",
    "Some-Team-Mod-1.2.0.zip",
  ] {
    let package = read(&mod_zip(&dir, file_name, manifest));

    assert_eq!(package.owner, "Local", "{file_name}");
    assert_eq!(package.full_name, "Local-Mod", "{file_name}");
  }
}

fn refusal(archive: &Path) -> NotAPackage {
  match local::read(archive) {
    Err(Error::NotAPackage(reason)) => reason,
    other => panic!("expected NotAPackage, got {other:?}"),
  }
}

#[test]
fn a_zip_without_a_manifest_is_not_a_package() {
  let dir = tempdir().unwrap();
  let archive = zip_at(&dir, "Author-Mod-1.0.0.zip", &[("plugins/Mod.dll", b"dll")]);

  assert_eq!(refusal(&archive), NotAPackage::NoManifest);
}

#[test]
fn a_name_thunderstore_would_not_accept_is_refused() {
  let dir = tempdir().unwrap();

  for name in ["", "../Mod", "My Mod", "My-Mod", "Mod/"] {
    let manifest = format!(r#"{{"name":"{name}","version_number":"1.0.0"}}"#);
    let archive = mod_zip(&dir, "build.zip", &manifest);

    assert_eq!(
      refusal(&archive),
      NotAPackage::InvalidName(name.to_string()),
      "{name:?}"
    );
  }
}

#[test]
fn a_version_thunderstore_would_not_accept_is_refused() {
  let dir = tempdir().unwrap();

  for version in [
    "",
    "1.0",
    "v1.0.0",
    "1.0.0-beta",
    "../1.0.0",
    "01.2.0",
    "4294967296.0.0",
  ] {
    let manifest = format!(r#"{{"name":"Mod","version_number":"{version}"}}"#);
    let archive = mod_zip(&dir, "build.zip", &manifest);

    assert_eq!(
      refusal(&archive),
      NotAPackage::InvalidVersion(version.to_string()),
      "{version:?}"
    );
  }
}

struct Profile {
  game: &'static str,
  base: TempDir,
  eco: Ecosystem,
}

impl Profile {
  fn new() -> Self {
    Self::for_game("valheim")
  }

  fn for_game(game: &'static str) -> Self {
    let base = tempdir().unwrap();

    profile::layout::create(base.path(), game, "Main").unwrap();

    Self {
      game,
      base,
      eco: Ecosystem::bundled(),
    }
  }

  fn dir(&self) -> PathBuf {
    profile::layout::profile_dir(self.base.path(), self.game, "Main")
  }

  fn install(&self, archive: &Path) -> thunderstore_engine::Result<local::LocalPackage> {
    local::install_in(
      &self.dir(),
      self.base.path(),
      &self.eco,
      self.game,
      archive,
      123,
    )
  }

  fn recorded(&self) -> Vec<ProfileMod> {
    profile::modlist::read(&self.dir()).unwrap()
  }

  fn set_enabled(&self, full_name: &str, enabled: bool) {
    let set = if enabled {
      profile::enable_mod_in
    } else {
      profile::disable_mod_in
    };

    set(&self.dir(), &self.eco, self.game, full_name).unwrap();
  }
}

#[test]
fn a_local_zip_installs_by_the_game_rules_and_is_recorded_as_local() {
  let dir = tempdir().unwrap();
  let profile = Profile::new();
  let archive = mod_zip(
    &dir,
    "Author-Mod-1.2.0.zip",
    r#"{"name":"Mod","version_number":"1.2.0","dependencies":["Owner-ModA-1.0.0"]}"#,
  );

  let package = profile.install(&archive).unwrap();

  assert_eq!(package.full_name, "Author-Mod");
  assert_eq!(
    std::fs::read(profile.dir().join("BepInEx/plugins/Author-Mod/Mod.dll")).unwrap(),
    b"dll"
  );

  let recorded = profile.recorded();
  let [entry] = recorded.as_slice() else {
    panic!("expected one entry, got {recorded:?}");
  };

  assert_eq!(entry.name, "Author-Mod");
  assert_eq!(entry.author_name, "Author");
  assert_eq!(entry.version_number.to_string(), "1.2.0");
  assert_eq!(entry.dependencies, ["Owner-ModA-1.0.0"]);
  assert_eq!(entry.installed_at_time, 123);
  assert!(entry.enabled);
  assert!(entry.local);
}

#[test]
fn a_rebuilt_zip_at_the_same_version_replaces_the_installed_files() {
  let dir = tempdir().unwrap();
  let profile = Profile::new();
  let manifest = r#"{"name":"Mod","version_number":"1.0.0"}"#;
  let first = zip_at(
    &dir,
    "first.zip",
    &[
      ("manifest.json", manifest.as_bytes()),
      ("plugins/Mod.dll", b"old"),
      ("plugins/Gone.dll", b"old"),
    ],
  );
  let rebuilt = zip_at(
    &dir,
    "rebuilt.zip",
    &[
      ("manifest.json", manifest.as_bytes()),
      ("plugins/Mod.dll", b"new"),
    ],
  );
  let plugins = profile.dir().join("BepInEx/plugins/Local-Mod");

  profile.install(&first).unwrap();
  profile.install(&rebuilt).unwrap();

  assert_eq!(std::fs::read(plugins.join("Mod.dll")).unwrap(), b"new");
  assert!(!plugins.join("Gone.dll").exists());
  assert_eq!(profile.recorded().len(), 1);
}

#[test]
fn a_refused_zip_leaves_the_profile_as_it_was() {
  let dir = tempdir().unwrap();
  let profile = Profile::new();
  let installed = mod_zip(
    &dir,
    "Author-Mod-1.0.0.zip",
    r#"{"name":"Mod","version_number":"1.0.0"}"#,
  );
  let refused = zip_at(&dir, "Author-Mod-2.0.0.zip", &[("plugins/Mod.dll", b"new")]);

  profile.install(&installed).unwrap();

  let before = std::fs::read(profile.dir().join("mods.yml")).unwrap();
  let result = profile.install(&refused);

  assert!(
    matches!(result, Err(Error::NotAPackage(NotAPackage::NoManifest))),
    "{result:?}"
  );
  assert_eq!(
    std::fs::read(profile.dir().join("mods.yml")).unwrap(),
    before
  );
  assert_eq!(
    std::fs::read(profile.dir().join("BepInEx/plugins/Author-Mod/Mod.dll")).unwrap(),
    b"dll"
  );
}

#[test]
fn an_unknown_game_is_refused_before_anything_is_extracted() {
  let dir = tempdir().unwrap();
  let base = tempdir().unwrap();
  let archive = mod_zip(
    &dir,
    "Author-Mod-1.0.0.zip",
    r#"{"name":"Mod","version_number":"1.0.0"}"#,
  );

  let result = local::install_in(
    &base.path().join("profile"),
    base.path(),
    &Ecosystem::bundled(),
    "not-a-game",
    &archive,
    123,
  );

  assert!(
    matches!(result, Err(Error::UnknownGame { .. })),
    "{result:?}"
  );
  assert_eq!(std::fs::read_dir(base.path()).unwrap().count(), 0);
}

#[test]
fn a_disabled_local_package_with_state_tracked_files_enables_again() {
  let dir = tempdir().unwrap();
  let profile = Profile::for_game("bonelab");
  let archive = zip_at(
    &dir,
    "Author-Mod-1.0.0.zip",
    &[
      (
        "manifest.json",
        br#"{"name":"Mod","version_number":"1.0.0"}"#,
      ),
      ("UserData/Mod.cfg", b"cfg"),
    ],
  );
  let tracked = profile.dir().join("UserData/Mod.cfg");

  profile.install(&archive).unwrap();

  assert!(tracked.exists());

  profile.set_enabled("Author-Mod", false);

  assert!(!tracked.exists());

  profile.set_enabled("Author-Mod", true);

  assert_eq!(std::fs::read(&tracked).unwrap(), b"cfg");
}

#[test]
fn a_failed_reinstall_keeps_the_files_the_installed_version_restores_from() {
  let dir = tempdir().unwrap();
  let profile = Profile::for_game("bonelab");
  let manifest = br#"{"name":"Mod","version_number":"1.0.0"}"#;
  let installed = zip_at(
    &dir,
    "first.zip",
    &[
      ("manifest.json", manifest),
      ("UserData/Mod.cfg", b"installed"),
    ],
  );
  let unroutable = zip_at(
    &dir,
    "rebuilt.zip",
    &[
      ("manifest.json", manifest),
      ("UserData/Mod.cfg", b"rebuilt"),
      ("one/Mod.dll", b"dll"),
      ("two/Mod.dll", b"dll"),
    ],
  );
  let tracked = profile.dir().join("UserData/Mod.cfg");

  profile.install(&installed).unwrap();

  let result = profile.install(&unroutable);

  assert!(matches!(result, Err(Error::Install(_))), "{result:?}");

  profile.set_enabled("Local-Mod", false);
  profile.set_enabled("Local-Mod", true);

  assert_eq!(std::fs::read(&tracked).unwrap(), b"installed");
}

#[test]
fn a_renamed_zip_replaces_the_local_package_it_rebuilds() {
  let dir = tempdir().unwrap();
  let profile = Profile::new();
  let first = mod_zip(
    &dir,
    "Author-Mod-1.0.0.zip",
    r#"{"name":"Mod","version_number":"1.0.0"}"#,
  );
  let renamed = mod_zip(
    &dir,
    "Author-Mod-1.0.0 (1).zip",
    r#"{"name":"Mod","version_number":"1.0.1"}"#,
  );

  profile.install(&first).unwrap();

  let package = profile.install(&renamed).unwrap();
  let recorded = profile.recorded();

  assert_eq!(package.full_name, "Author-Mod");
  assert_eq!(recorded.len(), 1, "{recorded:?}");
  assert_eq!(recorded[0].version_number.to_string(), "1.0.1");
  assert!(!profile.dir().join("BepInEx/plugins/Local-Mod").exists());
}

#[test]
fn an_import_skips_an_exported_local_package_and_installs_the_rest() {
  let mock = MockThunderstore::start();
  let cache = tempdir().unwrap();
  let client = mock
    .client_builder()
    .cache_dir(cache.path())
    .build()
    .unwrap();
  let rt = Runtime::new().unwrap();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let dir = tempdir().unwrap();
  let profile = Profile::new();
  let archive = mod_zip(
    &dir,
    "my-build.zip",
    r#"{"name":"Mod","version_number":"1.0.0"}"#,
  );

  profile.install(&archive).unwrap();
  rt.block_on(profile::install_mod(
    profile.base.path(),
    &profile.eco,
    &index,
    &client,
    "valheim",
    "Main",
    "Owner-ModC",
    456,
  ))
  .unwrap();

  let r2z = profile::portability::build_r2z_in(&profile.dir(), "Main").unwrap();
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &profile.base.path().join("imported"),
      profile.base.path(),
      &profile.eco,
      &index,
      &client,
      "valheim",
      &r2z,
      789,
    ))
    .unwrap();

  assert_eq!(imported.unavailable, ["Local-Mod-1.0.0"]);
  assert!(
    imported.installed.contains(&"Owner-ModC".to_string()),
    "{:?}",
    imported.installed
  );
}

#[test]
fn reimporting_a_profile_keeps_its_local_package() {
  let mock = MockThunderstore::start();
  let cache = tempdir().unwrap();
  let client = mock
    .client_builder()
    .cache_dir(cache.path())
    .build()
    .unwrap();
  let rt = Runtime::new().unwrap();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let dir = tempdir().unwrap();
  let profile = Profile::new();
  // Thunderstore also publishes Owner-ModA 1.0.0.
  let local_build = zip_at(
    &dir,
    "Owner-ModA-1.0.0.zip",
    &[
      (
        "manifest.json",
        br#"{"name":"ModA","version_number":"1.0.0"}"#,
      ),
      ("plugins/ModA.dll", b"local build"),
    ],
  );

  profile.install(&local_build).unwrap();
  profile.set_enabled("Owner-ModA", false);

  let r2z = profile::portability::build_r2z_in(&profile.dir(), "Main").unwrap();

  profile.set_enabled("Owner-ModA", true);

  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &profile.dir(),
      profile.base.path(),
      &profile.eco,
      &index,
      &client,
      "valheim",
      &r2z,
      789,
    ))
    .unwrap();
  let entry = profile
    .recorded()
    .into_iter()
    .find(|entry| entry.name == "Owner-ModA")
    .unwrap();

  assert_eq!(imported.unchanged, ["Owner-ModA"]);
  assert!(imported.installed.is_empty(), "{:?}", imported.installed);
  assert!(
    imported.unavailable.is_empty(),
    "{:?}",
    imported.unavailable
  );
  assert!(entry.local);
  assert!(!entry.enabled, "the export's disabled state applies");

  profile.set_enabled("Owner-ModA", true);

  assert_eq!(
    std::fs::read(profile.dir().join("BepInEx/plugins/Owner-ModA/ModA.dll")).unwrap(),
    b"local build"
  );
}

#[test]
fn a_local_package_meets_a_dependency_until_it_is_installed_by_name() {
  let mock = MockThunderstore::start();
  let cache = tempdir().unwrap();
  let client = mock
    .client_builder()
    .cache_dir(cache.path())
    .build()
    .unwrap();
  let rt = Runtime::new().unwrap();
  let index = rt.block_on(client.get_manifest()).unwrap();

  // Thunderstore publishes Owner-ModA 1.0.0: one local build is behind it, the
  // other shares its version.
  for version in ["0.9.0", "1.0.0"] {
    let dir = tempdir().unwrap();
    let profile = Profile::new();
    let manifest = format!(r#"{{"name":"ModA","version_number":"{version}"}}"#);
    let local_build = zip_at(
      &dir,
      &format!("Owner-ModA-{version}.zip"),
      &[
        ("manifest.json", manifest.as_bytes()),
        ("plugins/ModA.dll", b"local build"),
      ],
    );
    let mod_a = profile.dir().join("BepInEx/plugins/Owner-ModA/ModA.dll");
    let install = |full_name: &str| {
      rt.block_on(profile::install_mod(
        profile.base.path(),
        &profile.eco,
        &index,
        &client,
        "valheim",
        "Main",
        full_name,
        456,
      ))
    };

    profile.install(&local_build).unwrap();

    assert_eq!(install("Owner-ModC").unwrap(), ["Owner-ModC"], "{version}");
    assert_eq!(std::fs::read(&mod_a).unwrap(), b"local build", "{version}");
    assert!(local_entry(&profile, "Owner-ModA"), "{version}");

    assert_eq!(install("Owner-ModA").unwrap(), ["Owner-ModA"], "{version}");
    assert_eq!(std::fs::read(&mod_a).unwrap(), b"dll-bytes", "{version}");
    assert!(!local_entry(&profile, "Owner-ModA"), "{version}");
  }
}

fn local_entry(profile: &Profile, full_name: &str) -> bool {
  profile
    .recorded()
    .into_iter()
    .find(|entry| entry.name == full_name)
    .unwrap()
    .local
}
