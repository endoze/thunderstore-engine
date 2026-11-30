//! Export -> import round trip for a tracked mod set, fully offline.

use std::io::{Cursor, Write};

use mockito::Server;
use tempfile::tempdir;
use thunderstore_engine::Error;
use thunderstore_engine::client::ThunderstoreClient;
use thunderstore_engine::ecosystem::Ecosystem;
use thunderstore_engine::profile;
use tokio::runtime::Runtime;
use zip::write::{FileOptions, ZipWriter};

fn build_mod_zip() -> Vec<u8> {
  let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
  let opts: FileOptions<'_, '_, ()> =
    FileOptions::default().compression_method(zip::CompressionMethod::Stored);

  for (name, body) in [
    ("manifest.json", &b"{\"version_number\":\"1.0.0\"}"[..]),
    ("plugins/CoolMod.dll", &b"dll-bytes"[..]),
  ] {
    zip.start_file(name, opts).unwrap();
    zip.write_all(body).unwrap();
  }

  zip.finish().unwrap().into_inner()
}

fn index_json(server_url: &str) -> String {
  format!(
    r#"[{{"name":"CoolMod","full_name":"Author-CoolMod","owner":"Author","package_url":"https://example.com/CoolMod","date_created":"2024-01-01T12:00:00Z","date_updated":"2024-01-02T12:00:00Z","uuid4":"pkg","rating_score":1,"is_pinned":false,"is_deprecated":false,"has_nsfw_content":false,"categories":[],"versions":[{{"name":"CoolMod","full_name":"Author-CoolMod","description":"A cool mod","icon":"icon.png","version_number":"1.0.0","dependencies":[],"download_url":"{server_url}/dl/mod.zip","downloads":1,"date_created":"2024-01-01T12:00:00Z","website_url":"","is_active":true,"uuid4":"ver","file_size":1024}}]}}]"#
  )
}

#[test]
fn export_then_import_round_trips_into_a_new_target() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .expect_at_least(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();

  // Populate a source target and give it a config file worth carrying.
  let source = base.path().join("source");
  rt.block_on(profile::install_mod_in(
    &source,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-CoolMod",
    123,
  ))
  .unwrap();

  std::fs::create_dir_all(source.join("BepInEx/config")).unwrap();
  std::fs::write(source.join("BepInEx/config/Cool.cfg"), b"tuned").unwrap();

  let r2z = profile::portability::build_r2z_in(&source, "Shared").unwrap();

  // Import into a fresh target.
  let target = base.path().join("target");
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &r2z,
      456,
    ))
    .unwrap();

  assert_eq!(imported.installed, vec!["Author-CoolMod".to_string()]);
  assert!(imported.unchanged.is_empty());
  assert!(
    target
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll")
      .exists()
  );
  assert!(target.join("BepInEx/config/Cool.cfg").exists());
  assert_eq!(profile::modlist::read(&target).unwrap().len(), 1);

  dl.assert();
  idx.assert();
}

/// A mod the index does not have, such as one installed from a local zip, is
/// skipped and reported, and the rest of the import still finishes.
#[test]
fn an_import_skips_a_mod_the_index_does_not_have() {
  let mut server = Server::new();

  let _dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .create();
  let _idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();

  let source = base.path().join("source");

  rt.block_on(profile::install_mod_in(
    &source,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-CoolMod",
    1,
  ))
  .unwrap();

  std::fs::create_dir_all(source.join("BepInEx/config")).unwrap();
  std::fs::write(source.join("BepInEx/config/Cool.cfg"), b"tuned").unwrap();

  let r2z = profile::portability::build_r2z_in(&source, "Shared").unwrap();

  let target = base.path().join("target");
  let empty = thunderstore_engine::models::PackageIndex::from(Vec::new());
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &target,
      base.path(),
      &eco,
      &empty,
      &client,
      "valheim",
      &r2z,
      2,
    ))
    .unwrap();

  assert_eq!(imported.unavailable, ["Author-CoolMod-1.0.0"]);
  assert!(imported.installed.is_empty());
  assert!(target.join("BepInEx/config/Cool.cfg").exists());
  assert!(
    profile::modlist::read(&target)
      .unwrap_or_default()
      .is_empty()
  );
}

/// A client showing why an import stopped needs every mod that failed, not
/// only the first. A download failure stops the import, and the error still
/// names a mod the index does not have.
#[test]
fn a_failed_import_names_every_mod_that_failed() {
  let mut server = Server::new();

  let _idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let version = index
    .get_package_by_full_name("Author-CoolMod")
    .unwrap()
    .latest_version()
    .unwrap()
    .clone();
  let entries = [
    profile::mod_entry_from_version("Author-CoolMod", "Author", &version, 1),
    profile::mod_entry_from_version("Other-Mod", "Other", &version, 1),
  ];
  let export = profile::portability::export_format_from_mods("Gone", &entries);
  let yaml = profile::portability::export_r2x_to_string(&export).unwrap();

  // No download is mocked, so Author-CoolMod fails to download, and the index
  // has no Other-Mod.
  let error = rt
    .block_on(profile::portability::import_r2z_in(
      &base.path().join("target"),
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      yaml.as_bytes(),
      2,
    ))
    .unwrap_err();

  let Error::ImportUnfinished { failures } = &error else {
    panic!("unexpected error: {error}");
  };
  let failed: Vec<&str> = failures.iter().map(|(name, _)| name.as_str()).collect();

  assert_eq!(failed, ["Author-CoolMod-1.0.0", "Other-Mod-1.0.0"]);
  assert!(
    !matches!(failures[0].1, Error::UnresolvedDependency { .. }),
    "{error}"
  );
  assert!(
    matches!(failures[1].1, Error::UnresolvedDependency { .. }),
    "{error}"
  );

  let message = error.to_string();

  assert!(
    message.contains("importing Author-CoolMod-1.0.0: "),
    "{message}"
  );
  assert!(message.contains("importing Other-Mod-1.0.0: "), "{message}");
  assert!(message.ends_with("the import is unfinished (its config files were not restored)"));
}

/// `import_in` has to route one source string to the same place a caller
/// classifying it by hand would, and read the archive itself rather than being
/// handed its bytes. Both routes are driven here from the string alone.
#[test]
fn import_in_routes_a_file_path_and_a_directory_from_the_source_string_alone() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .expect_at_least(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let source = base.path().join("source");

  rt.block_on(profile::install_mod_in(
    &source,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-CoolMod",
    123,
  ))
  .unwrap();

  // The archive route: written to disk and named by path, so nothing but
  // `import_in` ever holds its bytes.
  let r2z_path = base.path().join("Shared.r2z");

  std::fs::write(
    &r2z_path,
    profile::portability::build_r2z_in(&source, "Shared").unwrap(),
  )
  .unwrap();

  let from_file = base.path().join("from-file");
  let outcome = rt
    .block_on(profile::portability::import_in(
      &from_file,
      base.path(),
      &eco,
      &client,
      "valheim",
      r2z_path.to_str().unwrap(),
      456,
    ))
    .unwrap();

  assert_eq!(
    outcome.source,
    profile::portability::ImportSource::Archive(r2z_path.clone())
  );
  assert_eq!(outcome.installed, vec!["Author-CoolMod".to_string()]);
  assert!(outcome.unchanged.is_empty());
  assert!(outcome.reinstalled.is_empty());
  assert!(
    from_file
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll")
      .exists()
  );

  // The directory route: the same call, a different string, and an adoption
  // rather than an install.
  let from_dir = base.path().join("from-dir");
  let outcome = rt
    .block_on(profile::portability::import_in(
      &from_dir,
      base.path(),
      &eco,
      &client,
      "valheim",
      source.to_str().unwrap(),
      789,
    ))
    .unwrap();

  assert_eq!(
    outcome.source,
    profile::portability::ImportSource::R2modmanDir(source.clone())
  );
  assert_eq!(outcome.installed, vec!["Author-CoolMod".to_string()]);
  assert!(outcome.unchanged.is_empty());
  assert!(
    from_dir
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll")
      .exists()
  );

  dl.assert();
  idx.assert();
}

/// The disabled-state restore in `install_batch` must run even when the batch
/// fails partway through, not only on a batch where every item succeeds.
///
/// `import_r2z_in_keeps_a_disabled_entry_disabled_despite_a_later_dependency_install`,
/// the only other test that drives `install_batch` through the full pipeline,
/// has every item succeed, so it cannot prove the restore still runs after a
/// failure. This test disables an installed mod, then runs a batch naming that
/// mod alongside a name the index cannot resolve, so the batch fails on the
/// second item after the first has already been reinstalled (and, absent the
/// restore, silently re-enabled).
#[test]
fn install_batch_reapplies_disabled_state_despite_a_mid_batch_failure() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .expect_at_least(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();
  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let target = base.path().join("target");

  rt.block_on(profile::install_mod_in(
    &target,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-CoolMod",
    1,
  ))
  .unwrap();

  profile::set_enabled_in(&target, &eco, "valheim", "Author-CoolMod", false).unwrap();

  assert!(
    target
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll.old")
      .exists(),
    "the disable must have suffixed the file, or this test proves nothing"
  );

  // "Author-Missing" resolves to nothing in the index, so the batch fails on
  // it after Author-CoolMod has already been reinstalled.
  let desired = vec!["Author-CoolMod".to_string(), "Author-Missing".to_string()];
  let mut batch = profile::plan_install_batch(&target, &desired, &[]).unwrap();

  // Forced so Author-CoolMod is really reinstalled at its recorded version,
  // which is the re-enable the restore has to undo.
  batch.force = true;

  assert_eq!(batch.protect_disabled, vec!["Author-CoolMod".to_string()]);

  let outcome = rt
    .block_on(profile::install_batch(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &batch,
      2,
    ))
    .unwrap();

  assert!(
    !outcome.is_ok(),
    "Author-Missing is unresolvable, so this must be the mid-batch failure case"
  );
  assert_eq!(outcome.succeeded, vec!["Author-CoolMod".to_string()]);
  assert_eq!(outcome.failed.len(), 1);
  assert_eq!(outcome.failed[0].0, "Author-Missing");

  let mods = profile::modlist::read(&target).unwrap();
  let cool_mod = mods.iter().find(|m| m.name == "Author-CoolMod").unwrap();

  assert!(
    !cool_mod.enabled,
    "a mid-batch failure must not leave a previously-disabled mod re-enabled"
  );
  assert!(
    target
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll.old")
      .exists(),
    "the disabled mod's files must stay in their disabled (.old) state"
  );

  dl.assert();
  idx.assert();
}

/// The sweep must run only once every desired name is adopted. Sweeping against
/// a partial record would delete mods that simply have not been reached yet.
#[test]
fn adoption_does_not_sweep_until_every_name_is_adopted() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .expect_at_least(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();
  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let target = base.path().join("target");

  // A folder left behind by an older installer that the record does not name.
  std::fs::create_dir_all(target.join("BepInEx/plugins/Legacy-Leftover")).unwrap();
  std::fs::write(
    target.join("BepInEx/plugins/Legacy-Leftover/old.dll"),
    b"dll",
  )
  .unwrap();

  // One name resolves, one does not, so adoption is incomplete.
  let desired = vec!["Author-CoolMod".to_string(), "Author-Missing".to_string()];

  assert!(profile::portability::needs_adoption(&target, &desired).unwrap());

  let outcome = rt
    .block_on(profile::portability::adopt_names_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &desired,
      1,
    ))
    .unwrap();

  assert_eq!(outcome.adopted, vec!["Author-CoolMod".to_string()]);
  assert!(outcome.unchanged.is_empty());
  assert_eq!(outcome.remaining, vec!["Author-Missing".to_string()]);
  assert!(
    outcome.swept.is_empty(),
    "an incomplete adoption must not sweep, got {:?}",
    outcome.swept
  );
  assert!(
    target
      .join("BepInEx/plugins/Legacy-Leftover/old.dll")
      .exists(),
    "the leftover must survive an incomplete adoption"
  );

  // Adoption is keyed on missing entries, not a missing record, so a retry is
  // still reported as needed even though mods.yml now exists.
  assert!(profile::portability::needs_adoption(&target, &desired).unwrap());

  dl.assert();
  idx.assert();
}

/// A `mods.yml` naming one package, shaped the way r2modman actually leaves one
/// on disk. Deliberately written as text rather than through `modlist::write`, so
/// no package index is needed to build a source profile and the offline test
/// below can keep its zero-expectation mocks.
fn adopted_mods_yml(full_name: &str, owner: &str, display: &str, version: &str) -> String {
  let (major, minor, patch) = match version.split('.').collect::<Vec<_>>()[..] {
    [major, minor, patch] => (major, minor, patch),
    _ => panic!("version must be major.minor.patch, got {version:?}"),
  };

  format!(
    "- manifestVersion: 1\n  name: {full_name}\n  authorName: {owner}\n  \
     websiteUrl: ''\n  displayName: {display}\n  description: A mod\n  \
     gameVersion: '0'\n  networkMode: both\n  packageType: other\n  \
     installMode: managed\n  installedAtTime: 1700000000000\n  loaders: []\n  \
     dependencies: []\n  incompatibilities: []\n  optionalDependencies: []\n  \
     versionNumber: {{major: {major}, minor: {minor}, patch: {patch}}}\n  \
     enabled: true\n  onlineSource: true\n  trustedPackage: false\n"
  )
}

/// A loader archive shaped like `denikson-BepInExPack_Valheim`: the payload nests
/// under the `rootFolder` the ecosystem snapshot names, so the install strips the
/// wrapper and the contents land at the target root.
///
/// `BepInEx/core/` matters specifically: it is a declared namespaced route, so a
/// loader file landing there directly rather than in an `<Owner-Name>/` folder is
/// the case that makes attributing adopted files by shape unsafe, and therefore
/// the reason a reinstall is the only way to get an exact file list.
fn build_loader_zip() -> Vec<u8> {
  let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
  let opts: FileOptions<'_, '_, ()> =
    FileOptions::default().compression_method(zip::CompressionMethod::Stored);

  for (name, body) in [
    ("manifest.json", &b"{\"version_number\":\"5.4.2200\"}"[..]),
    ("BepInExPack_Valheim/winhttp.dll", &b"proxy"[..]),
    ("BepInExPack_Valheim/BepInEx/core/BepInEx.dll", &b"core"[..]),
  ] {
    zip.start_file(name, opts).unwrap();
    zip.write_all(body).unwrap();
  }

  zip.finish().unwrap().into_inner()
}

/// An index serving the real `denikson-BepInExPack_Valheim` identifier, so
/// `Ecosystem::modloader_package` recognises it as a loader.
fn loader_index_json(server_url: &str) -> String {
  format!(
    r#"[{{"name":"BepInExPack_Valheim","full_name":"denikson-BepInExPack_Valheim","owner":"denikson","package_url":"https://example.com/BepInExPack_Valheim","date_created":"2024-01-01T12:00:00Z","date_updated":"2024-01-02T12:00:00Z","uuid4":"pkg-loader","rating_score":1,"is_pinned":false,"is_deprecated":false,"has_nsfw_content":false,"categories":[],"versions":[{{"name":"BepInExPack_Valheim","full_name":"denikson-BepInExPack_Valheim","description":"The loader","icon":"icon.png","version_number":"5.4.2200","dependencies":[],"download_url":"{server_url}/dl/loader.zip","downloads":1,"date_created":"2024-01-01T12:00:00Z","website_url":"","is_active":true,"uuid4":"ver-loader","file_size":1024}}]}}]"#
  )
}

#[test]
fn adopting_a_directory_that_names_no_loader_downloads_nothing() {
  let mut server = Server::new();

  // Zero-expectation mocks on both endpoints an adoption could reach, so
  // `.assert()` fails loudly if this path touches the network at all.
  let idx = server.mock("GET", "/pkg/").expect(0).create();
  let dl = server.mock("GET", "/dl/loader.zip").expect(0).create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let source = base.path().join("source");

  std::fs::create_dir_all(source.join("BepInEx/plugins/Author-CoolMod")).unwrap();
  std::fs::write(
    source.join("mods.yml"),
    adopted_mods_yml("Author-CoolMod", "Author", "CoolMod", "1.0.0"),
  )
  .unwrap();
  std::fs::write(
    source.join("BepInEx/plugins/Author-CoolMod/CoolMod.dll"),
    b"dll",
  )
  .unwrap();

  let target = base.path().join("target");
  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();

  let result = rt
    .block_on(profile::portability::adopt_r2modman_dir_in(
      &source,
      &target,
      base.path(),
      &eco,
      &client,
      "valheim",
      456,
    ))
    .unwrap();

  assert_eq!(result.adopted, vec!["Author-CoolMod".to_string()]);
  assert!(
    result.reinstalled.is_empty(),
    "an ordinary mod needs no install record, so nothing should be reinstalled"
  );
  // The adoption is still a copy: the mod's files came across as they were.
  assert!(
    target
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll")
      .exists()
  );

  // The index is fetched only once something actually needs reinstalling, so an
  // adoption with nothing to fix never reaches the network.
  idx.assert();
  dl.assert();
}

#[test]
fn adopting_a_directory_gives_an_unrecorded_loader_an_install_record() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/loader.zip")
    .with_status(200)
    .with_body(build_loader_zip())
    .expect_at_least(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(loader_index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  // A source shaped the way r2modman leaves one: the loader named in mods.yml,
  // its files on disk, and no `_state` tracker, because `_state` is this
  // engine's own invention.
  let source = base.path().join("source");

  std::fs::create_dir_all(source.join("BepInEx/core")).unwrap();
  std::fs::write(
    source.join("mods.yml"),
    adopted_mods_yml(
      "denikson-BepInExPack_Valheim",
      "denikson",
      "BepInExPack_Valheim",
      "5.4.2200",
    ),
  )
  .unwrap();
  std::fs::write(source.join("winhttp.dll"), b"proxy").unwrap();

  let target = base.path().join("target");
  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();

  let result = rt
    .block_on(profile::portability::adopt_r2modman_dir_in(
      &source,
      &target,
      base.path(),
      &eco,
      &client,
      "valheim",
      456,
    ))
    .unwrap();

  assert_eq!(
    result.reinstalled,
    vec!["denikson-BepInExPack_Valheim".to_string()]
  );

  // The record is the whole point: without it `ensure_removable` refuses, so the
  // adopted loader could never be uninstalled exactly.
  assert!(
    thunderstore_engine::install::state_file_path(&target, "denikson-BepInExPack_Valheim").exists(),
    "the adopted loader must end up with an install record"
  );
  assert!(
    profile::ensure_removable(&target, &eco, "denikson-BepInExPack_Valheim").is_ok(),
    "an adopted profile must be left in a state its own uninstall accepts"
  );
  assert_eq!(profile::modlist::read(&target).unwrap().len(), 1);

  dl.assert();
  idx.assert();
}

#[test]
fn adopting_a_directory_does_not_reinstall_a_loader_that_already_has_a_record() {
  let mut server = Server::new();

  let idx = server.mock("GET", "/pkg/").expect(0).create();
  let dl = server.mock("GET", "/dl/loader.zip").expect(0).create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let source = base.path().join("source");

  std::fs::create_dir_all(&source).unwrap();
  std::fs::write(
    source.join("mods.yml"),
    adopted_mods_yml(
      "denikson-BepInExPack_Valheim",
      "denikson",
      "BepInExPack_Valheim",
      "5.4.2200",
    ),
  )
  .unwrap();
  std::fs::write(source.join("winhttp.dll"), b"proxy").unwrap();

  // The target already carries a record for the loader. An empty file list is a
  // valid tracker and is enough to satisfy the precondition without claiming
  // ownership of any file, which keeps this test off the network entirely.
  let target = base.path().join("target");
  let record =
    thunderstore_engine::install::state_file_path(&target, "denikson-BepInExPack_Valheim");

  std::fs::create_dir_all(record.parent().unwrap()).unwrap();
  std::fs::write(
    &record,
    "modName: denikson-BepInExPack_Valheim\nfiles: []\n",
  )
  .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();

  let result = rt
    .block_on(profile::portability::adopt_r2modman_dir_in(
      &source,
      &target,
      base.path(),
      &eco,
      &client,
      "valheim",
      456,
    ))
    .unwrap();

  assert!(
    result.reinstalled.is_empty(),
    "a loader that already has a record must be left alone"
  );
  assert_eq!(
    result.adopted,
    vec!["denikson-BepInExPack_Valheim".to_string()]
  );

  idx.assert();
  dl.assert();
}

fn build_mod_zip_named(dll_name: &str) -> Vec<u8> {
  let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
  let opts: FileOptions<'_, '_, ()> =
    FileOptions::default().compression_method(zip::CompressionMethod::Stored);

  zip.start_file("manifest.json", opts).unwrap();
  zip.write_all(b"{\"version_number\":\"1.0.0\"}").unwrap();

  zip.start_file(format!("plugins/{dll_name}"), opts).unwrap();
  zip.write_all(b"dll-bytes").unwrap();

  zip.finish().unwrap().into_inner()
}

/// Two packages: `Author-Base` (no dependencies) and `Author-Top`, which
/// depends on `Author-Base`.
fn index_json_base_and_top(server_url: &str) -> String {
  format!(
    r#"[
      {{"name":"Base","full_name":"Author-Base","owner":"Author","package_url":"https://example.com/Author-Base","date_created":"2024-01-01T12:00:00Z","date_updated":"2024-01-02T12:00:00Z","uuid4":"pkg-base","rating_score":1,"is_pinned":false,"is_deprecated":false,"has_nsfw_content":false,"categories":[],"versions":[{{"name":"Base","full_name":"Author-Base","description":"Base mod","icon":"icon.png","version_number":"1.0.0","dependencies":[],"download_url":"{server_url}/dl/base.zip","downloads":1,"date_created":"2024-01-01T12:00:00Z","website_url":"","is_active":true,"uuid4":"ver-base","file_size":1024}}]}},
      {{"name":"Top","full_name":"Author-Top","owner":"Author","package_url":"https://example.com/Author-Top","date_created":"2024-01-01T12:00:00Z","date_updated":"2024-01-02T12:00:00Z","uuid4":"pkg-top","rating_score":1,"is_pinned":false,"is_deprecated":false,"has_nsfw_content":false,"categories":[],"versions":[{{"name":"Top","full_name":"Author-Top","description":"Top mod","icon":"icon.png","version_number":"1.0.0","dependencies":["Author-Base-1.0.0"],"download_url":"{server_url}/dl/top.zip","downloads":1,"date_created":"2024-01-01T12:00:00Z","website_url":"","is_active":true,"uuid4":"ver-top","file_size":1024}}]}}
    ]"#
  )
}

/// Serves the [`index_json_base_and_top`] index and both archives, returning the
/// mocks so a test can assert each archive was fetched exactly as often as it
/// expects. `top_zip` is the body served for `Author-Top`, so a test can make
/// that install fail.
fn serve_base_and_top(
  server: &mut Server,
  top_zip: Vec<u8>,
  base_hits: usize,
  top_hits: usize,
) -> (mockito::Mock, mockito::Mock, mockito::Mock) {
  let base_dl = server
    .mock("GET", "/dl/base.zip")
    .with_status(200)
    .with_body(build_mod_zip_named("BaseMod.dll"))
    .expect(base_hits)
    .create();
  let top_dl = server
    .mock("GET", "/dl/top.zip")
    .with_status(200)
    .with_body(top_zip)
    .expect(top_hits)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json_base_and_top(&server.url()))
    .create();

  (base_dl, top_dl, idx)
}

/// Regression guard for the property that an entry the export marked
/// disabled stays disabled even when a later mod pulls it in as a
/// dependency: the export lists a disabled entry (`Author-Base`) before an
/// enabled entry that depends on it (`Author-Top`). Installing `Author-Top`
/// re-installs `Author-Base` as its dependency, which upserts `mods.yml`
/// with `enabled: true`, so if the disabled state were not restored after
/// every install in the batch has completed, `Author-Top`'s later install
/// would silently flip `Author-Base` back to enabled.
#[test]
fn import_r2z_in_keeps_a_disabled_entry_disabled_despite_a_later_dependency_install() {
  let mut server = Server::new();
  let (base_dl, top_dl, idx) =
    serve_base_and_top(&mut server, build_mod_zip_named("TopMod.dll"), 1, 1);

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();

  // Build a source `mods.yml` directly (no install pipeline involved), with
  // the disabled entry listed first so the export preserves that order.
  let base_version = index
    .get_package_by_full_name("Author-Base")
    .unwrap()
    .latest_version()
    .unwrap()
    .clone();
  let top_version = index
    .get_package_by_full_name("Author-Top")
    .unwrap()
    .latest_version()
    .unwrap()
    .clone();

  let mut base_entry = profile::mod_entry_from_version("Author-Base", "Author", &base_version, 1);
  base_entry.enabled = false;

  let top_entry = profile::mod_entry_from_version("Author-Top", "Author", &top_version, 1);

  let source = base.path().join("source");

  profile::modlist::write(&source, &[base_entry, top_entry]).unwrap();

  let r2z = profile::portability::build_r2z_in(&source, "Shared").unwrap();

  // Import into a fresh target, exercising the real install + dependency
  // resolution path.
  let target = base.path().join("target");
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &r2z,
      999,
    ))
    .unwrap();

  assert_eq!(
    imported.installed,
    vec!["Author-Base".to_string(), "Author-Top".to_string()]
  );

  let mods = profile::modlist::read(&target).unwrap();
  let base_mod = mods.iter().find(|m| m.name == "Author-Base").unwrap();
  let top_mod = mods.iter().find(|m| m.name == "Author-Top").unwrap();

  assert!(
    !base_mod.enabled,
    "Author-Base was exported disabled and must stay disabled even though \
     Author-Top's later install re-installs it as a dependency"
  );
  assert!(top_mod.enabled);

  base_dl.assert();
  top_dl.assert();
  idx.assert();
}

/// Same package as [`build_mod_zip`], plus a per-mod config file the package
/// ships with a default value.
fn build_mod_zip_with_config() -> Vec<u8> {
  let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
  let opts: FileOptions<'_, '_, ()> =
    FileOptions::default().compression_method(zip::CompressionMethod::Stored);

  for (name, body) in [
    ("manifest.json", &b"{\"version_number\":\"1.0.0\"}"[..]),
    ("plugins/CoolMod.dll", &b"dll-bytes"[..]),
    ("plugins/Cool.cfg", &b"PACKAGE-DEFAULT"[..]),
  ] {
    zip.start_file(name, opts).unwrap();
    zip.write_all(body).unwrap();
  }

  zip.finish().unwrap().into_inner()
}

/// Regression guard for `import_r2z_in`'s install-then-extract ordering: a
/// per-mod config under `BepInEx/plugins/<Owner-Name>/` is `Subdir`-tracked,
/// so (re)installing its owning mod always rewrites it with the package's
/// default. Extracting the export's configs before installing would let that
/// default clobber the user's exported config the moment its mod installs;
/// extracting after must leave the exported config in place.
#[test]
fn import_r2z_in_lets_an_exported_per_mod_config_survive_the_reinstall() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip_with_config())
    .expect_at_least(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();

  // Populate a source target, then simulate the user hand-tuning the mod's
  // own config away from the package default.
  let source = base.path().join("source");

  rt.block_on(profile::install_mod_in(
    &source,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-CoolMod",
    123,
  ))
  .unwrap();

  let config_path = source.join("BepInEx/plugins/Author-CoolMod/Cool.cfg");

  assert_eq!(
    std::fs::read_to_string(&config_path).unwrap(),
    "PACKAGE-DEFAULT"
  );
  std::fs::write(&config_path, b"USER-TUNED").unwrap();

  let r2z = profile::portability::build_r2z_in(&source, "Shared").unwrap();

  // Import into a fresh target, exercising the real install pipeline so the
  // package's own config is (re)written before the export is extracted.
  let target = base.path().join("target");

  rt.block_on(profile::portability::import_r2z_in(
    &target,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    &r2z,
    456,
  ))
  .unwrap();

  assert_eq!(
    std::fs::read_to_string(target.join("BepInEx/plugins/Author-CoolMod/Cool.cfg")).unwrap(),
    "USER-TUNED",
    "the exported per-mod config must survive the package's default install"
  );

  dl.assert();
  idx.assert();
}

#[test]
fn import_r2z_in_enables_a_mod_the_target_has_disabled_at_the_same_version() {
  let mut server = Server::new();

  let _dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .create();
  let _idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let source = base.path().join("source");
  let target = base.path().join("target");

  for dir in [&source, &target] {
    rt.block_on(profile::install_mod_in(
      dir,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      "Author-CoolMod",
      1,
    ))
    .unwrap();
  }

  profile::set_enabled_in(&target, &eco, "valheim", "Author-CoolMod", false).unwrap();

  let r2z = profile::portability::build_r2z_in(&source, "Shared").unwrap();

  // The target already records this version, so the import skips the
  // reinstall that used to re-enable the mod as a side effect.
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &r2z,
      2,
    ))
    .unwrap();

  assert!(
    imported.installed.is_empty(),
    "got: {:?}",
    imported.installed
  );
  assert_eq!(
    imported.unchanged,
    vec!["Author-CoolMod".to_string()],
    "a mod skipped as current is reported as unchanged, not installed"
  );

  let mods = profile::modlist::read(&target).unwrap();

  assert!(
    mods
      .iter()
      .find(|m| m.name == "Author-CoolMod")
      .unwrap()
      .enabled,
    "the export records the mod enabled, so the import must leave it enabled"
  );
  assert!(
    target
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll")
      .exists()
  );
}

/// `fs::copy(p, p)` opens the destination with `O_TRUNC` before reading the
/// source, so copying a tree onto itself zeroes every file and reports success on
/// each one. A zero-length file here is the signature of that bug.
#[test]
fn importing_a_directory_into_itself_is_refused_before_anything_is_truncated() {
  let dir = tempdir().unwrap();
  let target = dir.path().join("profile");

  std::fs::create_dir_all(target.join("BepInEx/config")).unwrap();
  std::fs::write(target.join("winhttp.dll"), b"loader-proxy-bytes").unwrap();
  std::fs::write(target.join("BepInEx/config/mod.cfg"), b"hand-tuned = true").unwrap();

  let result = profile::portability::import_r2modman_dir(&target, &target);

  assert!(
    result.is_err(),
    "importing a directory into itself must be refused"
  );

  for path in [
    target.join("winhttp.dll"),
    target.join("BepInEx/config/mod.cfg"),
  ] {
    let size = std::fs::metadata(&path).unwrap().len();

    assert!(size > 0, "{} was truncated to {size} bytes", path.display());
  }

  // A source inside the target, and a source containing it, are refused for the
  // same reason: the copy would read the tree it is writing.
  let nested = target.join("nested");

  std::fs::create_dir_all(&nested).unwrap();

  assert!(profile::portability::ensure_disjoint_trees(&nested, &target).is_err());
  assert!(profile::portability::ensure_disjoint_trees(&target, &nested).is_err());

  // A sibling outside the target is fine.
  let outside = dir.path().join("elsewhere");

  std::fs::create_dir_all(&outside).unwrap();

  assert!(profile::portability::ensure_disjoint_trees(&outside, &target).is_ok());
}

/// A not-yet-created path cannot be canonicalized whole, so `ensure_disjoint_trees`
/// must still resolve a symlinked ancestor further up the chain rather than
/// falling back to comparing the raw, unresolved spelling. Reached through the
/// symlink, `alias/shared/nested_will_be_created` really names a path inside
/// `real/profiles/shared` itself, even though `nested_will_be_created` has not
/// been created and `copy_tree` would be the one to create it.
#[test]
#[cfg(unix)]
fn ensure_disjoint_trees_resolves_a_symlinked_ancestor_even_when_the_leaf_does_not_exist_yet() {
  use std::os::unix::fs::symlink;

  let dir = tempdir().unwrap();
  let real_profiles = dir.path().join("real").join("profiles");
  let shared = real_profiles.join("shared");

  std::fs::create_dir_all(&shared).unwrap();

  let alias = dir.path().join("alias");

  symlink(&real_profiles, &alias).unwrap();

  let not_yet_created = alias.join("shared").join("nested_will_be_created");

  assert!(
    profile::portability::ensure_disjoint_trees(&shared, &not_yet_created).is_err(),
    "a not-yet-created path reached through a symlinked ancestor must still be \
     recognised as nested inside the source"
  );
}

/// A bare `.r2x` manifest (no zip wrapper) is a valid import: it just carries
/// no config files. `import_r2z_in` must install the listed mod rather than
/// hard-failing on the missing zip container.
#[test]
fn import_r2z_in_accepts_a_bare_r2x_manifest_with_no_configs() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .expect_at_least(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();

  // `ExportFormat`/`ExportMod` are `#[non_exhaustive]`, so build the manifest
  // through the public constructors rather than a struct literal.
  let version = index
    .get_package_by_full_name("Author-CoolMod")
    .unwrap()
    .latest_version()
    .unwrap()
    .clone();
  let entry = profile::mod_entry_from_version("Author-CoolMod", "Author", &version, 1);
  let export = profile::portability::export_format_from_mods("Bare", &[entry]);
  let yaml = profile::portability::export_r2x_to_string(&export).unwrap();

  let target = base.path().join("target");
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      yaml.as_bytes(),
      789,
    ))
    .unwrap();

  assert_eq!(imported.installed, vec!["Author-CoolMod".to_string()]);
  assert!(target.join("mods.yml").exists());
  assert!(
    target
      .join("BepInEx/plugins/Author-CoolMod/CoolMod.dll")
      .exists()
  );

  dl.assert();
  idx.assert();
}

/// An import over a target that already holds part of the profile has to say
/// which mods it installed and which it left alone, so a caller can report
/// "already installed" the way a plain install does. Importing the same profile
/// a second time installs nothing.
#[test]
fn import_in_reports_mods_the_target_already_has_as_unchanged() {
  let mut server = Server::new();
  let (base_dl, top_dl, idx) =
    serve_base_and_top(&mut server, build_mod_zip_named("TopMod.dll"), 1, 1);
  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let source = base.path().join("source");
  let target = base.path().join("target");

  rt.block_on(profile::install_mod_in(
    &source,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-Top",
    1,
  ))
  .unwrap();
  rt.block_on(profile::install_mod_in(
    &target,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-Base",
    1,
  ))
  .unwrap();

  let r2z_path = base.path().join("Shared.r2z");

  std::fs::write(
    &r2z_path,
    profile::portability::build_r2z_in(&source, "Shared").unwrap(),
  )
  .unwrap();

  let first = rt
    .block_on(profile::portability::import_in(
      &target,
      base.path(),
      &eco,
      &client,
      "valheim",
      r2z_path.to_str().unwrap(),
      2,
    ))
    .unwrap();

  assert_eq!(first.installed, vec!["Author-Top".to_string()]);
  assert_eq!(first.unchanged, vec!["Author-Base".to_string()]);

  let second = rt
    .block_on(profile::portability::import_in(
      &target,
      base.path(),
      &eco,
      &client,
      "valheim",
      r2z_path.to_str().unwrap(),
      3,
    ))
    .unwrap();

  assert!(second.installed.is_empty(), "got: {:?}", second.installed);
  assert_eq!(
    second.unchanged,
    vec!["Author-Base".to_string(), "Author-Top".to_string()]
  );

  base_dl.assert();
  top_dl.assert();
  idx.assert();
}

/// A desired name the record already holds at the version that would be
/// installed is left alone, and the outcome has to keep it apart from the names
/// this adoption actually installed.
#[test]
fn adopt_names_in_reports_an_already_recorded_name_as_unchanged() {
  let mut server = Server::new();
  let (base_dl, top_dl, idx) =
    serve_base_and_top(&mut server, build_mod_zip_named("TopMod.dll"), 1, 1);
  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let target = base.path().join("target");

  rt.block_on(profile::install_mod_in(
    &target,
    base.path(),
    &eco,
    &index,
    &client,
    "valheim",
    "Author-Base",
    1,
  ))
  .unwrap();

  let desired = vec!["Author-Base".to_string(), "Author-Top".to_string()];
  let outcome = rt
    .block_on(profile::portability::adopt_names_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &desired,
      2,
    ))
    .unwrap();

  assert_eq!(outcome.adopted, vec!["Author-Top".to_string()]);
  assert_eq!(outcome.unchanged, vec!["Author-Base".to_string()]);
  assert!(outcome.remaining.is_empty(), "got: {:?}", outcome.remaining);
  assert!(outcome.failed.is_empty(), "got: {:?}", outcome.failed);

  base_dl.assert();
  top_dl.assert();
  idx.assert();
}

/// A desired mod installed as a dependency of another desired mod whose own
/// install then fails was still installed by this run, so it has to be reported
/// as adopted, not as unchanged. The batch outcome cannot say so on its own: the
/// failed install drops what it installed before erroring, and the dependency's
/// own attempt then finds it current.
#[test]
fn adopt_names_in_reports_a_dependency_installed_before_its_dependent_failed_as_adopted() {
  let mut server = Server::new();
  let (base_dl, top_dl, idx) = serve_base_and_top(&mut server, b"not a zip archive".to_vec(), 1, 1);
  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let target = base.path().join("target");

  // Top first, so its failing install is the one that reaches Base.
  let desired = vec!["Author-Top".to_string(), "Author-Base".to_string()];
  let outcome = rt
    .block_on(profile::portability::adopt_names_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &desired,
      2,
    ))
    .unwrap();

  let failed: Vec<&str> = outcome
    .failed
    .iter()
    .map(|(name, _)| name.as_str())
    .collect();

  assert_eq!(outcome.adopted, vec!["Author-Base".to_string()]);
  assert!(outcome.unchanged.is_empty(), "got: {:?}", outcome.unchanged);
  assert_eq!(outcome.remaining, vec!["Author-Top".to_string()]);
  assert_eq!(failed, vec!["Author-Top"]);

  base_dl.assert();
  top_dl.assert();
  idx.assert();
}

/// A desired name the record already holds, whose upgrade to the latest version
/// fails, is not adopted (nothing was installed), not unchanged (it is out of
/// date), and not remaining (it is recorded). It is reported in `failed` alone.
#[test]
fn adopt_names_in_reports_a_failed_upgrade_only_as_failed() {
  let mut server = Server::new();

  let dl = server
    .mock("GET", "/dl/mod.zip")
    .with_status(200)
    .with_body(b"not a zip archive")
    .expect(1)
    .create();
  let idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();
  let target = base.path().join("target");

  // Recorded at 0.9.0 while the index offers 1.0.0, so adoption tries to
  // upgrade it, and the unreadable archive makes that upgrade fail.
  let mut old_version = index
    .get_package_by_full_name("Author-CoolMod")
    .unwrap()
    .latest_version()
    .unwrap()
    .clone();

  old_version.version_number = Some("0.9.0".to_string());

  let entry = profile::mod_entry_from_version("Author-CoolMod", "Author", &old_version, 1);

  profile::modlist::write(&target, &[entry]).unwrap();

  let desired = vec!["Author-CoolMod".to_string()];
  let outcome = rt
    .block_on(profile::portability::adopt_names_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      &desired,
      2,
    ))
    .unwrap();

  let failed: Vec<&str> = outcome
    .failed
    .iter()
    .map(|(name, _)| name.as_str())
    .collect();

  assert!(outcome.adopted.is_empty(), "got: {:?}", outcome.adopted);
  assert!(outcome.unchanged.is_empty(), "got: {:?}", outcome.unchanged);
  assert!(outcome.remaining.is_empty(), "got: {:?}", outcome.remaining);
  assert_eq!(failed, vec!["Author-CoolMod"]);

  dl.assert();
  idx.assert();
}

/// `Author-CoolMod` 1.0.0 and 2.0.0 (latest).
fn index_json_two_versions(server_url: &str) -> String {
  let version = |number: &str, file: &str, created: &str| {
    format!(
      r#"{{"name":"CoolMod","full_name":"Author-CoolMod","description":"A cool mod","icon":"icon.png","version_number":"{number}","dependencies":[],"download_url":"{server_url}/dl/{file}","downloads":1,"date_created":"{created}","website_url":"","is_active":true,"uuid4":"ver-{number}","file_size":1024}}"#
    )
  };

  format!(
    r#"[{{"name":"CoolMod","full_name":"Author-CoolMod","owner":"Author","package_url":"https://example.com/CoolMod","date_created":"2024-01-01T12:00:00Z","date_updated":"2024-01-02T12:00:00Z","uuid4":"pkg","rating_score":1,"is_pinned":false,"is_deprecated":false,"has_nsfw_content":false,"categories":[],"versions":[{},{}]}}]"#,
    version("2.0.0", "mod-2.zip", "2024-01-02T12:00:00Z"),
    version("1.0.0", "mod-1.zip", "2024-01-01T12:00:00Z"),
  )
}

/// A bare `.r2x` naming `Author-CoolMod` at `version_number`.
fn export_at(
  index: &thunderstore_engine::models::PackageIndex,
  version_number: &str,
  enabled: bool,
) -> String {
  export_of(index, &[version_number], enabled)
}

/// A bare `.r2x` naming `Author-CoolMod` once at each of `version_numbers`.
fn export_of(
  index: &thunderstore_engine::models::PackageIndex,
  version_numbers: &[&str],
  enabled: bool,
) -> String {
  let template = index
    .get_package_by_full_name("Author-CoolMod")
    .unwrap()
    .versions
    .into_iter()
    .find(|v| v.version_number.as_deref() == Some("1.0.0"))
    .unwrap();
  let entries: Vec<_> = version_numbers
    .iter()
    .map(|version_number| {
      let mut version = template.clone();

      version.version_number = Some(version_number.to_string());

      let mut entry = profile::mod_entry_from_version("Author-CoolMod", "Author", &version, 1);

      entry.enabled = enabled;

      entry
    })
    .collect();
  let export = profile::portability::export_format_from_mods("Pinned", &entries);

  profile::portability::export_r2x_to_string(&export).unwrap()
}

#[test]
fn import_installs_the_exported_version_not_the_latest() {
  let mut server = Server::new();

  let old_dl = server
    .mock("GET", "/dl/mod-1.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .expect(1)
    .create();
  let new_dl = server
    .mock("GET", "/dl/mod-2.zip")
    .with_status(200)
    .with_body(build_mod_zip())
    .expect(0)
    .create();
  let _idx = server
    .mock("GET", "/pkg/")
    .with_status(200)
    .with_header("Content-Type", "application/json")
    .with_header("Last-Modified", "Wed, 21 Feb 2024 15:30:45 GMT")
    .with_body(index_json_two_versions(&server.url()))
    .create();

  let cache = tempdir().unwrap();
  let base = tempdir().unwrap();

  let client = ThunderstoreClient::builder()
    .package_index_url(format!("{}/pkg/", server.url()))
    .base_url(server.url())
    .cache_dir(cache.path())
    .build()
    .unwrap();

  let rt = Runtime::new().unwrap();
  let eco = Ecosystem::bundled();
  let index = rt.block_on(client.get_manifest()).unwrap();

  let target = base.path().join("target");
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &target,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      export_at(&index, "1.0.0", true).as_bytes(),
      1,
    ))
    .unwrap();

  assert_eq!(imported.installed, vec!["Author-CoolMod".to_string()]);

  let recorded = profile::modlist::read(&target).unwrap();

  assert_eq!(recorded.len(), 1);
  assert_eq!(recorded[0].version_number.to_string(), "1.0.0");

  let missing = base.path().join("missing");
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &missing,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      export_at(&index, "9.9.9", true).as_bytes(),
      2,
    ))
    .unwrap();

  assert_eq!(imported.unavailable, ["Author-CoolMod-9.9.9"]);
  assert!(
    profile::modlist::read(&missing)
      .unwrap_or_default()
      .is_empty()
  );

  // A disabled entry at a missing version is skipped too, not failed because
  // the mod it never installed cannot be disabled.
  let missing_disabled = base.path().join("missing-disabled");
  let imported = rt
    .block_on(profile::portability::import_r2z_in(
      &missing_disabled,
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      export_at(&index, "9.9.9", false).as_bytes(),
      3,
    ))
    .unwrap();

  assert_eq!(imported.unavailable, ["Author-CoolMod-9.9.9"]);

  // Two exported versions the index both has conflict; neither is missing, so
  // the import fails rather than reporting them unavailable.
  let error = rt
    .block_on(profile::portability::import_r2z_in(
      &base.path().join("conflict"),
      base.path(),
      &eco,
      &index,
      &client,
      "valheim",
      export_of(&index, &["1.0.0", "2.0.0"], true).as_bytes(),
      4,
    ))
    .unwrap_err();

  assert!(matches!(error, Error::ImportUnfinished { .. }), "{error}");

  old_dl.assert();
  new_dl.assert();
}
