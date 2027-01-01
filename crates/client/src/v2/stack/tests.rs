use super::*;

/// One folder for each test, with these files.
fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let top = std::env::temp_dir().join(format!("cairn-stack-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    for (path, text) in files {
        let path = top.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    top
}

/// `name version`, in the order of the names. Languages and programs that come with the file are left out.
fn names(name: &str, files: &[(&str, &str)]) -> Vec<String> {
    let top = folder(name, files);
    let stack = read(&top, &find(&top, false));
    stack.checked().unwrap();
    std::fs::remove_dir_all(top).unwrap();
    stack
        .uses
        .into_iter()
        .filter(|it| matches!(it.shelf, Shelf::Package | Shelf::Thing) || it.version.is_some())
        .map(|it| format!("{} {}", it.name, it.version.unwrap_or_default()))
        .collect()
}

#[test]
fn cargo_names_what_the_workspace_uses_first() {
    let lock = r#"
version = 4
[[package]]
name = "shop"
version = "0.1.0"
dependencies = ["rand 0.8.5", "sqlx", "ledger"]
[[package]]
name = "rand"
version = "0.8.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "rand"
version = "0.10.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
[[package]]
name = "sqlx"
version = "0.8.6"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = ["rand 0.10.1"]
[[package]]
name = "ledger"
version = "2.0.0"
source = "git+https://git.example.test/acme/ledger#1234567"
[[package]]
name = "vault-client"
version = "1.0.0"
source = "sparse+https://crates.example.test/index/"
"#;
    assert_eq!(
        names("cargo", &[("Cargo.lock", lock)]),
        [
            "own/ledger 2.0.0",
            "own/shop 0.1.0",
            "own/vault-client 1.0.0",
            "rand 0.8.5",
            "sqlx 0.8.6"
        ]
    );
}

#[test]
fn npm_says_what_is_private() {
    let lock = r#"{"name": "@acme/shop", "lockfileVersion": 3, "packages": {
        "": {"name": "@acme/shop", "dependencies": {"next": "^15", "chalk": "^5", "@acme/pay": "^1"}, "workspaces": ["web"]},
        "web": {"name": "web", "dependencies": {"zod": "^4"}},
        "node_modules/web": {"resolved": "web", "link": true},
        "node_modules/next": {"version": "15.5.2", "resolved": "https://registry.npmjs.org/next/-/next-15.5.2.tgz"},
        "node_modules/next/node_modules/chalk": {"version": "6.0.0"},
        "node_modules/chalk": {"version": "5.6.2"},
        "node_modules/@acme/pay": {"version": "1.4.0", "resolved": "https://registry.npmjs.org/@acme/pay/-/pay-1.4.0.tgz"},
        "node_modules/@blue/log": {"version": "3.1.0"},
        "node_modules/@red/log": {"version": "2.0.0", "resolved": "https://npm.example.test/@red/log-2.0.0.tgz"},
        "node_modules/cut": {"name": "string-width", "version": "4.2.3"},
        "node_modules/typescript": {"version": "5.9.3"},
        "node_modules/zod": {"version": "3.0.0"},
        "web/node_modules/zod": {"version": "4.1.0"}}}"#;
    let npmrc = "@blue:registry = https://npm.example.test/\n//npm.example.test/:_authToken=x\n";
    assert_eq!(
        names("npm", &[("package-lock.json", lock), (".npmrc", npmrc)]),
        [
            "chalk 5.6.2",
            "next 15.5.2",
            "own/@acme/pay 1.4.0",
            "own/@acme/shop ",
            "own/@blue/log 3.1.0",
            "own/@red/log 2.0.0",
            "own/web ",
            "string-width 4.2.3",
            "typescript 5.9.3",
            "zod 4.1.0"
        ]
    );
    // The form before npm 7.
    let old = r#"{"name": "shop", "lockfileVersion": 1, "dependencies": {
        "next": {"version": "9.5.5", "dependencies": {"chalk": {"version": "2.4.2"}}},
        "ledger": {"version": "git+ssh://git@git.example.test/acme/ledger.git#1234567"}}}"#;
    assert_eq!(
        names("npm-old", &[("package-lock.json", old)]),
        ["chalk 2.4.2", "next 9.5.5", "own/ledger ", "own/shop "]
    );
}

#[test]
fn pnpm_is_read_in_each_of_its_forms() {
    let want = [
        "next 15.5.2",
        "own/@acme/shop ",
        "own/ledger ",
        "own/pay ",
        "react 19.0.0",
        "string-width 4.2.3",
    ];
    let package = ("package.json", r#"{"name": "@acme/shop"}"#);
    let nine = "
lockfileVersion: '9.0'
importers:
  .:
    dependencies:
      next: {specifier: ^15, version: 15.5.2(react@19.0.0)}
      pay: {specifier: 'workspace:*', version: link:pay}
      cut: {specifier: 'npm:string-width@4', version: string-width@4.2.3}
packages:
  next@15.5.2:
    resolution: {integrity: sha512-x}
  react@19.0.0:
    resolution: {integrity: sha512-x}
  string-width@4.2.3:
    resolution: {integrity: sha512-x}
  ledger@https://git.example.test/acme/ledger/tar.gz/1234567:
    resolution: {tarball: https://git.example.test/acme/ledger/tar.gz/1234567}
";
    assert_eq!(names("pnpm9", &[package, ("pnpm-lock.yaml", nine)]), want);
    let six = "
lockfileVersion: '6.0'
dependencies:
  next: {specifier: ^15, version: 15.5.2(react@19.0.0)}
  pay: {specifier: 'workspace:*', version: link:pay}
packages:
  /next@15.5.2(react@19.0.0):
    resolution: {integrity: sha512-x}
  /react@19.0.0:
    resolution: {integrity: sha512-x}
  /string-width@4.2.3:
    resolution: {integrity: sha512-x}
  /ledger@1.0.0:
    resolution: {repo: 'https://git.example.test/acme/ledger', commit: '1234567', type: git}
";
    let mut with_version = want;
    with_version[2] = "own/ledger 1.0.0";
    assert_eq!(
        names("pnpm6", &[package, ("pnpm-lock.yaml", six)]),
        with_version
    );
    let twelve = "---
lockfileVersion: '9.0'
importers:
  .:
    packageManagerDependencies:
      pnpm: {specifier: 12.30.1, version: 12.30.1}
packages:
  '@pnpm/exe@12.30.1':
    resolution: {integrity: sha512-x}
---
{
\t\"lockfileVersion\": \"13.0\",
\t\"projects\": {
\t\t\".\": {\"dependencies\": {\"next\": {\"specifier\": \"^15\", \"version\": \"15.5.2\",}, \"pay\": \"link:pay\", \"cut\": \"string-width@4.2.3\",},},
\t},
\t\"packages\": {
\t\t\"next@15.5.2\": {\"integrity\": \"sha512-x\",},
\t\t\"react@19.0.0\": {\"integrity\": \"sha512-x\",},
\t\t\"string-width@4.2.3\": {\"integrity\": \"sha512-x\",},
\t\t\"ledger@file:ledger\": {},
\t},
}
";
    let mut with_pnpm = want.to_vec();
    with_pnpm.insert(4, "pnpm 12.30.1");
    assert_eq!(
        names("pnpm12", &[package, ("pnpm-lock.yaml", twelve)]),
        with_pnpm
    );
}

#[test]
fn python_has_one_name_for_each_package() {
    let uv = r#"
[[package]]
name = "shop"
version = "0.1.0"
source = { virtual = "." }
dependencies = [{ name = "sqlalchemy" }]
[package.dev-dependencies]
dev = [{ name = "numpy", version = "2.2.6", source = { registry = "https://pypi.org/simple" } }]
[[package]]
name = "sqlalchemy"
version = "2.0.44"
source = { registry = "https://pypi.org/simple" }
[[package]]
name = "numpy"
version = "2.2.6"
source = { registry = "https://pypi.org/simple" }
[[package]]
name = "numpy"
version = "2.4.0"
source = { registry = "https://pypi.org/simple" }
[[package]]
name = "acme-auth"
version = "1.0.0"
source = { registry = "https://pypi.example.test/simple" }
"#;
    assert_eq!(
        names("uv", &[("uv.lock", uv)]),
        [
            "numpy 2.2.6",
            "own/acme-auth 1.0.0",
            "own/shop 0.1.0",
            "sqlalchemy 2.0.44"
        ]
    );
    let poetry = r#"
[[package]]
name = "Typing_Extensions"
version = "4.15.0"
[[package]]
name = "acme-auth"
version = "1.0.0"
[package.source]
type = "legacy"
url = "https://pypi.example.test/simple"
reference = "acme"
"#;
    let own = "[project]\nname = \"Shop\"\n";
    assert_eq!(
        names(
            "poetry",
            &[("poetry.lock", poetry), ("pyproject.toml", own)]
        ),
        [
            "own/acme-auth 1.0.0",
            "own/shop ",
            "typing-extensions 4.15.0"
        ]
    );
}

#[test]
fn go_takes_the_versions_that_the_build_uses() {
    let module = "module github.com/acme/shop/v2

go 1.27.3

require (
\tgithub.com/spf13/cobra v1.8.1
\tgithub.com/acme/ledger v0.3.0
\tgolang.org/x/net v0.50.0 // indirect
\tcode.example.test/kelp/kit v1.0.0
\texample.org/fork v1.2.0
\texample.org/gone v1.0.0
)

require github.com/stretchr/testify v1.11.1

replace example.org/fork => ../fork
";
    let sums = "github.com/spf13/cobra v1.7.0/go.mod h1:x
github.com/spf13/cobra v1.8.1 h1:x
golang.org/x/net v0.50.0/go.mod h1:x
github.com/stretchr/testify v1.11.1 h1:x
";
    let mut all = Collected::default();
    go::read(module, sums, "*.corp.test, code.example.test/*", &mut all);
    let said: Vec<String> = all
        .stack()
        .uses
        .into_iter()
        .map(|it| format!("{} {}", it.name, it.version.unwrap_or_default()))
        .collect();
    assert_eq!(
        said,
        [
            "github.com/spf13/cobra 1.8.1",
            "github.com/stretchr/testify 1.11.1",
            "go 1.27.3",
            "golang.org/x/net 0.50.0",
            "own/code.example.test/kelp/kit 1.0.0",
            "own/example.org/fork 1.2.0",
            "own/github.com/acme/ledger 0.3.0",
            "own/github.com/acme/shop/v2 "
        ]
    );
}

#[test]
fn files_for_ci_and_containers_name_programs_and_services() {
    let read = |text: &str| {
        let mut all = Collected::default();
        files::of_ci(text, &mut all);
        let uses = all.stack().uses.into_iter();
        uses.map(|it| format!("{} {}", it.name, it.version.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let workflow = "
on: push
jobs:
  test:
    services:
      db: {image: 'postgres:17.2-alpine'}
    steps:
      - uses: actions/setup-node@v5
        with: {node-version: 24}
      - run: |
          FOO=1 pnpm install
          sudo make test && ./deploy
      - uses: acme/private-action@v1
";
    assert_eq!(
        read(workflow),
        [
            "github-actions ",
            "make ",
            "node 24",
            "pnpm ",
            "postgresql 17.2"
        ]
    );
    let compose = "
services:
  cache: {image: 'docker.io/library/redis:8'}
  app: {image: 'registry.example.test/acme/till:3', command: till serve}
";
    assert_eq!(read(compose), ["docker ", "redis 8"]);
    let gitlab = "
test:
  image: python:3.13
  services: ['mysql:8.4']
  script: [poetry install, poetry run pytest]
";
    assert_eq!(
        read(gitlab),
        ["gitlab ", "mysql 8.4", "poetry ", "python 3.13"]
    );
}

#[test]
fn a_broken_file_and_one_of_a_test_say_nothing() {
    let all = names(
        "aside",
        &[
            ("Cargo.lock", "[[package]\nname"),
            ("package-lock.json", "{"),
            ("pnpm-lock.yaml", "a: [b"),
            ("go.mod", "\u{0}\u{1}"),
            (
                "tests/fixtures/uv.lock",
                "[[package]]\nname = \"x\"\nversion = \"1.0\"",
            ),
        ],
    );
    assert!(all.is_empty(), "{all:?}");
}

#[test]
fn a_change_of_a_file_changes_the_mark() {
    let top = folder("mark", &[("go.mod", "module a")]);
    let files = find(&top, false);
    assert_eq!(files, [PathBuf::from("go.mod")]);
    let before = mark(&top, &files, true);
    assert_eq!(before, mark(&top, &files, true));
    assert_ne!(before, mark(&top, &files, false), "another branch");
    std::fs::write(top.join("go.mod"), "module abc").unwrap();
    assert_ne!(before, mark(&top, &files, true));
    std::fs::remove_dir_all(top).unwrap();
}
