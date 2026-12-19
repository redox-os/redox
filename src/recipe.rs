use std::{
    collections::BTreeSet,
    convert::TryInto,
    fs,
    path::{Path, PathBuf},
};

use pkg::{PackageError, PackageName};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{WALK_DEPTH, bail_other_err, cook::package as cook_package, staged_pkg};

/// Specifies how to download the source for a recipe
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SourceRecipe {
    /// Reuse the source directory of another package
    ///
    /// This is useful when a single source repo contains multiple projects which each have their
    /// own recipe to build them.
    SameAs {
        /// Relative path to the package for which to reuse the source dir
        same_as: String,
    },
    /// Path source
    Path {
        /// The path to the source
        path: String,
    },
    /// A git repository source
    Git {
        /// The URL for the git repository, such as https://gitlab.redox-os.org/redox-os/ion.git
        git: String,
        /// The URL for an upstream repository
        upstream: Option<String>,
        /// The optional branch of the git repository to track, such as master. Please specify to
        /// make updates to the rev easier
        branch: Option<String>,
        /// The optional revision of the git repository to use for builds. Please specify for
        /// reproducible builds
        rev: Option<String>,
        /// The optional config to clone with treeless clone. Default is true if "rev" added
        shallow_clone: Option<bool>,
        /// A list of patch files to apply to the source
        #[serde(default)]
        patches: Vec<String>,
        /// Optional script to run to prepare the source
        script: Option<String>,
    },
    /// A tar file source
    Tar {
        /// The URL of a tar source
        tar: String,
        /// The optional blake3 sum of the tar file. Please specify this to make reproducible
        /// builds more reliable
        blake3: Option<String>,
        /// A list of patch files to apply to the source
        #[serde(default)]
        patches: Vec<String>,
        /// Optional script to run to prepare the source, such as ./autogen.sh
        script: Option<String>,
    },
}

/// Specifies how to build a recipe
#[derive(Debug, Clone, Deserialize, PartialEq, Serialize)]
#[serde(tag = "template")]
#[derive(Default)]
pub enum BuildKind {
    /// Will not build (for meta packages)
    #[serde(rename = "none")]
    #[default]
    None,
    /// Will download compiled package from remote
    #[serde(rename = "remote")]
    Remote,
    /// Will build and install using cargo
    #[serde(rename = "cargo")]
    Cargo {
        /// Path relative to source dir, where to run Cargo
        #[serde(default)]
        cargopath: Option<String>,
        /// Additional flags to cargo
        #[serde(default)]
        cargoflags: Vec<String>,
        /// List of packages to build, if Cargo.toml is a workspace.
        /// Binary names will not be prefixed.
        #[serde(default)]
        cargopackages: Vec<String>,
        /// List of examples to build, if there's an "examples" dir.
        /// Binary names will be prefixed.
        #[serde(default)]
        cargoexamples: Vec<String>,
        /// whether to remove --locked, common for libraries.
        #[serde(default)]
        clearlocked: bool,
        /// whether to force prefix packages with recipe name
        #[serde(default)]
        cargopackagesprefixed: bool,
    },
    /// Will build and install using configure and make
    #[serde(rename = "configure")]
    Configure {
        #[serde(default)]
        configureflags: Vec<String>,
    },
    /// Will build and install using cmake
    #[serde(rename = "cmake")]
    Cmake {
        #[serde(default)]
        cmakeflags: Vec<String>,
    },
    /// Will build and install using meson
    #[serde(rename = "meson")]
    Meson {
        #[serde(default)]
        mesonflags: Vec<String>,
    },
    /// Will build and install using python pip
    #[serde(rename = "python")]
    Python {
        #[serde(default)]
        pyprojectpath: Option<String>,
        #[serde(default)]
        pipflags: Vec<String>,
        /// Some recipes need to run setup.py,
        /// other does not allow running setup.py.
        /// This defaults to not run setup.py, but if build result in error,
        /// like "invalid command 'dist_info'", set this on.
        #[serde(default)]
        legacysetup: bool,
    },
    /// Will build and install using custom commands
    #[serde(rename = "custom")]
    Custom { script: String },
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct BuildRecipe {
    #[serde(flatten)]
    pub kind: BuildKind,
    pub dependencies: Vec<PackageName>,
    pub compiler: Option<BuildCompiler>,
    #[serde(rename = "dev-dependencies")]
    pub dev_dependencies: Vec<PackageName>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct PackageRecipe {
    pub dependencies: Vec<PackageName>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub triggers: Vec<pkg::Trigger>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct OptionalPackageRecipe {
    pub name: String,
    pub dependencies: Vec<PackageName>,
    pub files: Vec<String>,
}

/// Everything required to build a Redox package
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Recipe {
    pub description: Option<String>,
    /// Specifies how to download the source for this recipe
    pub source: Option<SourceRecipe>,
    /// Specifies how to build this recipe
    pub build: BuildRecipe,
    /// Specifies how to package this recipe
    pub package: PackageRecipe,
    /// Specifies optional packages based from this recipe
    #[serde(rename = "optional-packages")]
    pub optional_packages: Vec<OptionalPackageRecipe>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Serialize)]
pub enum BuildCompiler {
    #[serde(rename = "gcc")]
    Gcc,
    #[serde(rename = "clang")]
    Clang,
    #[serde(rename = "gcc-no-lto")]
    GccNoLTO,
    #[serde(rename = "clang-no-lto")]
    ClangNoLTO,
    #[serde(rename = "no-lto")]
    NoLTO,
    #[serde(rename = "wasm")]
    Wasm,
}

impl BuildRecipe {
    pub fn new(kind: BuildKind) -> Self {
        let mut build = Self::default();
        build.kind = kind;
        build
    }

    pub fn set_as_remote(&mut self) {
        if self.kind == BuildKind::None {
            // BuildKind::Remote won't handle remote meta-packages
            return;
        }
        self.kind = BuildKind::Remote;
        self.dev_dependencies = Vec::new();
    }

    pub fn set_as_none(&mut self) {
        self.kind = BuildKind::None;
        self.dependencies = Vec::new();
        self.dev_dependencies = Vec::new();
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RecipeRule {
    Source,
    Binary,
    Local,
    Ignore,
}

impl RecipeRule {
    pub fn inverted_default(self) -> Self {
        if self == RecipeRule::Binary {
            RecipeRule::Source
        } else {
            RecipeRule::Binary
        }
    }
    pub fn from_repo_binary(repo_binary: bool) -> Self {
        if repo_binary {
            RecipeRule::Binary
        } else {
            RecipeRule::Source
        }
    }
}

impl<'a> TryFrom<&'a str> for RecipeRule {
    type Error = &'a str;

    fn try_from(value: &'a str) -> Result<Self, Self::Error> {
        Ok(match value {
            "source" => Self::Source,
            "binary" => Self::Binary,
            "local" => Self::Local,
            "ignore" => Self::Ignore,
            v => return Err(v),
        })
    }
}

impl From<RecipeRule> for &'static str {
    fn from(value: RecipeRule) -> Self {
        match value {
            RecipeRule::Source => "source",
            RecipeRule::Binary => "binary",
            RecipeRule::Local => "local",
            RecipeRule::Ignore => "ignore",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CookRecipe {
    pub name: PackageName,
    pub dir: PathBuf,
    pub recipe: Recipe,
    pub target: &'static str,
    /// If false, it's listed on install config
    pub is_deps: bool,
    // TODO: change to Option<RecipeRule>
    pub rule: String,
    /// whether if this recipe is pinned from cookbook.lock
    pub pinned: bool,
}

impl Recipe {
    pub fn new(file: &PathBuf) -> Result<Recipe, PackageError> {
        if !file.is_file() {
            return Err(PackageError::FileMissing(file.clone()));
        }
        let toml = fs::read_to_string(file)
            .map_err(|err| PackageError::FileError(err.raw_os_error(), file.clone()))?;
        let recipe: Recipe =
            toml::from_str(&toml).map_err(|err| PackageError::Parse(err, Some(file.clone())))?;
        Ok(recipe)
    }

    pub fn get_packages_list(&self) -> Vec<Option<&OptionalPackageRecipe>> {
        let mut packages: Vec<Option<&OptionalPackageRecipe>> =
            self.optional_packages.iter().map(Some).collect();
        // the mandatory package, put last because of cook_build
        packages.push(None);
        packages
    }
}

impl CookRecipe {
    pub fn new(name: PackageName, dir: PathBuf, mut recipe: Recipe) -> Result<Self, PackageError> {
        let target = if name.is_host() {
            redoxer::host_target()
        } else {
            redoxer::target()
        };
        if name.is_host() {
            let thisname = name.without_host();
            let fn_map = |p: PackageName| {
                if crate::is_hosted() {
                    if p.name() == thisname {
                        None
                    } else {
                        Some(p.with_prefix(pkg::PackagePrefix::Any))
                    }
                } else if p.is_host() {
                    if p.name() == thisname { None } else { Some(p) }
                } else if p.is_target() {
                    None
                } else {
                    Some(p.with_host())
                }
            };
            recipe.build.dependencies = recipe
                .build
                .dependencies
                .into_iter()
                .filter_map(fn_map)
                .collect();
            recipe.build.dev_dependencies = recipe
                .build
                .dev_dependencies
                .into_iter()
                .filter_map(fn_map)
                .collect();
            // package deps is not applicable to host recipes
            recipe.package.dependencies = Vec::new()
        }
        Ok(Self {
            name,
            dir,
            recipe,
            target,
            is_deps: false,
            rule: "".into(),
            pinned: false,
        })
    }

    pub fn dummy(name: &PackageName) -> Self {
        Self {
            dir: PathBuf::new(),
            is_deps: false,
            name: name.clone(),
            recipe: Recipe::default(),
            target: redoxer::target(),
            pinned: false,
            rule: "".into(),
        }
    }

    pub fn from_name(name: PackageName) -> Result<Self, PackageError> {
        let dir = staged_pkg::find(name.name())
            .ok_or_else(|| PackageError::PackageNotFound(name.clone()))?;
        let file = dir.join("recipe.toml");
        let recipe = Recipe::new(&file)?;
        Self::new(name, dir.to_path_buf(), recipe)
    }

    pub fn from_list(names: Vec<PackageName>) -> Result<Vec<Self>, PackageError> {
        let mut packages = Vec::new();
        for name in names {
            packages.push(Self::from_name(name)?);
        }
        Ok(packages)
    }

    pub fn from_path(dir: &Path, read_recipe: bool, is_host: bool) -> Result<Self, PackageError> {
        let file = dir.join("recipe.toml");
        let mut name: PackageName = dir.file_name().unwrap().try_into()?;
        if is_host {
            name = name.with_host();
        }
        let recipe = if read_recipe {
            Recipe::new(&file)?
        } else {
            // clean/unfetch don't need to read recipe
            Recipe::default()
        };
        Self::new(name, dir.to_path_buf(), recipe)
    }

    fn new_recursive(
        names: &[PackageName],
        recurse_build_deps: bool,
        recurse_dev_build_deps: bool,
        recurse_package_deps: bool,
        collect_build_deps: bool,
        collect_package_deps: bool,
        collect_self: bool,
        recursion: usize,
    ) -> Result<Vec<Self>, PackageError> {
        if recursion == 0 {
            return Err(PackageError::Recursion(Default::default()));
        }

        let mut recipes = Vec::new();
        let mut recipes_set = BTreeSet::new();
        for name in names {
            let recipe = Self::from_name(name.clone())?;

            if recurse_build_deps {
                let dependencies = Self::new_recursive(
                    &recipe.recipe.build.dependencies,
                    recurse_build_deps,
                    recurse_dev_build_deps,
                    recurse_package_deps,
                    collect_build_deps,
                    collect_package_deps,
                    collect_build_deps,
                    recursion - 1,
                )
                .map_err(|mut err| {
                    err.append_recursion(name);
                    err
                })?;

                for dependency in dependencies {
                    if !recipes_set.contains(&dependency.name) {
                        recipes_set.insert(dependency.name.clone());
                        recipes.push(dependency);
                    }
                }
            }

            if recurse_dev_build_deps {
                let dependencies = Self::new_recursive(
                    &recipe.recipe.build.dev_dependencies,
                    recurse_build_deps,
                    recurse_dev_build_deps,
                    recurse_package_deps,
                    collect_build_deps,
                    collect_package_deps,
                    collect_build_deps,
                    recursion - 1,
                )
                .map_err(|mut err| {
                    err.append_recursion(name);
                    err
                })?;

                for dependency in dependencies {
                    if !recipes_set.contains(&dependency.name) {
                        recipes_set.insert(dependency.name.clone());
                        recipes.push(dependency);
                    }
                }
            }

            if recurse_package_deps {
                let dependencies = Self::new_recursive(
                    &recipe.recipe.package.dependencies,
                    recurse_build_deps,
                    recurse_dev_build_deps,
                    recurse_package_deps,
                    collect_build_deps,
                    collect_package_deps,
                    collect_package_deps,
                    recursion - 1,
                )
                .map_err(|mut err| {
                    err.append_recursion(name);
                    err
                })?;

                for dependency in dependencies {
                    if !recipes_set.contains(&dependency.name) {
                        recipes_set.insert(dependency.name.clone());
                        recipes.push(dependency);
                    }
                }
            }

            if collect_self && !recipes_set.contains(&recipe.name) {
                recipes_set.insert(recipe.name.clone());
                recipes.push(recipe);
            }
        }

        Ok(recipes)
    }

    pub fn get_build_deps_recursive(
        names: &[PackageName],
        include_dev: bool,
    ) -> Result<Vec<Self>, PackageError> {
        let packages = Self::new_recursive(
            names,
            true,
            include_dev,
            false,
            true,
            false,
            true,
            WALK_DEPTH,
        )?;

        Ok(packages)
    }

    pub fn get_package_deps_recursive(
        names: &[PackageName],
        include_names: bool,
    ) -> Result<Vec<PackageName>, PackageError> {
        // recurse_build_deps == true here as libraries (build deps) can have runtime files (package deps)
        let packages = Self::new_recursive(
            names,
            true,
            false,
            true,
            false,
            true,
            include_names,
            WALK_DEPTH,
        )?;

        Ok(packages.into_iter().map(|p| p.name).collect())
    }

    pub fn get_all_deps_names_recursive(
        names: &[PackageName],
        include_dev: bool,
    ) -> Result<Vec<PackageName>, PackageError> {
        let packages =
            Self::new_recursive(names, true, include_dev, true, true, true, true, WALK_DEPTH)?;

        Ok(packages.into_iter().map(|p| p.name).collect())
    }

    /// reload self back to the recipe.toml, with preserving effect from `self.rule`
    pub fn reload_recipe(&mut self) -> Result<(), PackageError> {
        if self.pinned {
            // TODO: print?
            return Ok(());
        }
        self.recipe = Self::from_path(&self.dir, true, self.name.is_host())?.recipe;
        let _ = self.apply_filesystem_config(&self.rule.clone());
        Ok(())
    }

    /// returns stage dir, pkgar file and toml file.
    pub fn stage_paths(&self) -> (PathBuf, PathBuf, PathBuf) {
        let r = self.name.suffix().map(|p| OptionalPackageRecipe {
            name: p.to_string(),
            ..Default::default()
        });
        cook_package::package_stage_paths(r.as_ref(), &self.target_dir())
    }

    /// returns target dir which is depending on the "host:" prefix
    pub fn target_dir(&self) -> PathBuf {
        self.dir.join("target").join(self.target)
    }

    pub fn apply_filesystem_config(&mut self, rule: &str) -> crate::Result<()> {
        match rule {
            // build from source as usual
            "source" => {}
            // keep local changes
            "local" => self.recipe.source = None,
            // download from remote build
            "binary" => {
                self.recipe.source = None;
                self.recipe.build.set_as_remote();
            }
            // don't build this recipe (unlikely to go here unless some deps need it)
            // TODO: Note that we're assuming this being ignored from e.g. metapackages
            // TODO: Will totally broke build if this recipe needed as some other build dependencies
            "ignore" => {
                self.recipe.source = None;
                self.recipe.build.set_as_none();
            }
            rule => {
                bail_other_err!(
                    "Invalid pkg config {} = {:?}\nExpecting either 'source', 'local', 'binary' or 'ignore'",
                    self.name.as_str(),
                    rule
                );
            }
        }
        self.rule = rule.to_string();

        Ok(())
    }

    pub fn guess_version(&self) -> Option<String> {
        let recipe = &self.recipe;
        if recipe.build.kind == BuildKind::None {
            return Some("".into()); // signifies a meta package
        } else if let Some(v) = &recipe.package.version {
            return Some(v.to_string());
        }

        let re = VersionExtractor::new();
        let mut dir = self.dir.to_path_buf();
        if let Some(r) = &recipe.source {
            match r {
                SourceRecipe::Tar {
                    tar,
                    blake3: _,
                    patches: _,
                    script: _,
                } => {
                    if let Some(ver) = re.extract_ver(tar) {
                        return Some(ver);
                    }
                }
                SourceRecipe::Git {
                    git: _,
                    upstream: _,
                    branch,
                    rev,
                    shallow_clone: _,
                    patches: _,
                    script: _,
                } => {
                    if let Some(rev) = rev
                        && let Some(ver) = re.extract_ver(rev)
                    {
                        return Some(ver);
                    }
                    if let Some(branch) = branch
                        && let Some(ver) = re.extract_ver(branch)
                    {
                        return Some(ver);
                    }
                }
                SourceRecipe::SameAs { same_as } => {
                    dir = self.dir.join(same_as);
                }
                _ => {}
            }
        };

        let cargo_path = dir.join("source/Cargo.toml");
        if let Some(ver) = VersionExtractor::extract_cargo_ver(&cargo_path) {
            return Some(ver);
        }
        None
    }

    /// Get the name for recipe that is used as the build source
    pub fn canon_recipe_name(&self) -> PackageName {
        // TODO: I hope nobody is nesting same_as...
        if let Some(SourceRecipe::SameAs { same_as }) = &self.recipe.source {
            if let Some(name) = Path::new(&same_as)
                .file_name()
                .and_then(|p| p.to_str())
                .and_then(|p| PackageName::new(p).ok())
            {
                return name;
            } else {
                eprintln!(
                    "canon_recipe_name(): the same_as path for recipe {} is not valid",
                    self.name.as_str()
                )
            }
        }

        self.name.clone()
    }
}

// TODO: Wrap these vectors in a struct

pub fn recipes_mark_as_deps(names: &[PackageName], packages: &mut Vec<CookRecipe>) {
    for package in packages.iter_mut() {
        package.is_deps = !names.contains(&package.name);
    }
}

pub fn recipes_flatten_package_names(packages: Vec<CookRecipe>) -> Vec<CookRecipe> {
    let mut new_packages = Vec::new();
    let mut packages_set = BTreeSet::new();
    for mut package in packages {
        let is_host = package.name.is_host();
        let mut name = package.name.with_suffix(None);
        if is_host {
            name = name.with_host();
        }
        if !packages_set.contains(name.as_str()) {
            packages_set.insert(name.to_string());
            package.name = name;
            new_packages.push(package);
        }
    }
    new_packages
}
/// Fail early if a recipe configured as `ignore` is still required as a
/// build dependency of another recipe that will be built.
pub fn validate_filesystem_rules(recipes: &[CookRecipe]) -> crate::Result<()> {
    let ignored: BTreeSet<String> = recipes
        .iter()
        .filter(|r| r.rule == "ignore")
        .map(|r| r.name.without_prefix().to_string())
        .collect();
    if ignored.is_empty() {
        return Ok(());
    }
    for recipe in recipes {
        if recipe.rule == "ignore" {
            continue;
        }
        if matches!(
            recipe.recipe.build.kind,
            BuildKind::None | BuildKind::Remote
        ) {
            // Not built from source, so build dependencies are irrelevant.
            continue;
        }
        let mut ignored_dependencies: Vec<&str> = Vec::new();
        for dep in recipe
            .recipe
            .build
            .dependencies
            .iter()
            .chain(recipe.recipe.build.dev_dependencies.iter())
        {
            let dep = dep.without_prefix();

            if ignored.contains(dep) {
                ignored_dependencies.push(dep);
            }
        }
        if !ignored_dependencies.is_empty() {
            bail_other_err!(
                "Invalid filesystem config: the following packages are configured as \"ignore\" but are required as build dependencies by {:?}: {:?}",
                ignored_dependencies,
                recipe.name.as_str(),
            );
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub struct AutoDeps {
    pub packages: BTreeSet<PackageName>,
}

pub struct VersionExtractor {
    regex: Regex,
}

impl Default for VersionExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl VersionExtractor {
    pub fn new() -> Self {
        Self {
            regex: Regex::new(r"\d+(\.\d+){1,2}").unwrap(),
        }
    }
    pub fn extract_ver(&self, text: &str) -> Option<String> {
        if let Some(arm) = self.regex.captures(text) {
            return Some(arm.get(0)?.as_str().to_string());
        }
        None
    }
    fn extract_cargo_ver(path: &Path) -> Option<String> {
        let content = std::fs::read_to_string(path).ok()?;
        let manifest = content.parse::<toml::Table>().ok()?;

        if let Some(version) = manifest
            .get("package")
            .and_then(|pkg| pkg.get("version"))
            .and_then(|v| v.as_str())
        {
            return Some(version.to_string());
        }

        if let Some(version) = manifest
            .get("workspace")
            .and_then(|ws| ws.get("package"))
            .and_then(|pkg| pkg.get("version"))
            .and_then(|v| v.as_str())
        {
            return Some(version.to_string());
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use pkg::PackageName;

    #[test]
    fn git_cargo_recipe() {
        use crate::recipe::{BuildKind, BuildRecipe, Recipe, SourceRecipe};

        let recipe: Recipe = toml::from_str(
            r#"
            [source]
            git = "https://gitlab.redox-os.org/redox-os/acid.git"
            branch = "master"
            rev = "06344744d3d55a5ac9a62a6059cb363d40699bbc"

            [build]
            template = "cargo"
        "#,
        )
        .unwrap();

        assert_eq!(
            recipe,
            Recipe {
                source: Some(SourceRecipe::Git {
                    git: "https://gitlab.redox-os.org/redox-os/acid.git".to_string(),
                    upstream: None,
                    branch: Some("master".to_string()),
                    rev: Some("06344744d3d55a5ac9a62a6059cb363d40699bbc".to_string()),
                    patches: Vec::new(),
                    script: None,
                    shallow_clone: None,
                }),
                build: BuildRecipe::new(BuildKind::Cargo {
                    cargopath: None,
                    cargoflags: Vec::new(),
                    cargopackages: Vec::new(),
                    cargoexamples: Vec::new(),
                    clearlocked: false,
                    cargopackagesprefixed: false,
                }),
                ..Default::default()
            }
        );
    }

    #[test]
    fn tar_custom_recipe() {
        use crate::recipe::{BuildKind, BuildRecipe, Recipe, SourceRecipe};

        let recipe: Recipe = toml::from_str(
            r#"
            [source]
            tar = "http://downloads.xiph.org/releases/ogg/libogg-1.3.3.tar.xz"
            blake3 = "8220c0e4082fa26c07b10bfe31f641d2e33ebe1d1bb0b20221b7016bc8b78a3a"

            [build]
            template = "custom"
            script = "make"
        "#,
        )
        .unwrap();

        assert_eq!(
            recipe,
            Recipe {
                source: Some(SourceRecipe::Tar {
                    tar: "http://downloads.xiph.org/releases/ogg/libogg-1.3.3.tar.xz".to_string(),
                    blake3: Some(
                        "8220c0e4082fa26c07b10bfe31f641d2e33ebe1d1bb0b20221b7016bc8b78a3a"
                            .to_string()
                    ),
                    patches: Vec::new(),
                    script: None,
                }),
                build: BuildRecipe::new(BuildKind::Custom {
                    script: "make".to_string()
                }),
                ..Default::default()
            }
        );
    }

    #[test]
    fn meta_recipe() {
        use crate::recipe::{BuildKind, BuildRecipe, PackageRecipe, Recipe};

        let recipe: Recipe = toml::from_str(
            r#"
            [package]
            dependencies = [
                "gcc13",
            ]
        "#,
        )
        .unwrap();

        assert_eq!(
            recipe,
            Recipe {
                source: None,
                build: BuildRecipe::new(BuildKind::None),
                package: PackageRecipe {
                    dependencies: vec![PackageName::new("gcc13").unwrap()],
                    ..Default::default()
                },
                ..Default::default()
            }
        );
    }

    #[test]
    fn ignore_required_by_build_dep_is_rejected() {
        use crate::recipe::{BuildKind, BuildRecipe, CookRecipe, validate_filesystem_rules};

        let mut ignored = CookRecipe::dummy(&PackageName::new("libogg").unwrap());
        ignored.rule = "ignore".into();

        let mut dependent = CookRecipe::dummy(&PackageName::new("libvorbis").unwrap());
        dependent.recipe.build = BuildRecipe::new(BuildKind::Custom {
            script: "make".to_string(),
        });
        dependent.recipe.build.dependencies = vec![PackageName::new("libogg").unwrap()];

        let err = validate_filesystem_rules(&[ignored, dependent]).unwrap_err();
        let msg = format!("{}", err);
        assert!(
            msg.contains("libogg") && msg.contains("libvorbis"),
            "unexpected error: {msg}"
        );
    }
    #[test]
    fn ignore_multiple_required_by_build_dep_are_rejected() {
        use crate::recipe::{BuildKind, BuildRecipe, CookRecipe, validate_filesystem_rules};

        let mut ignored_ogg = CookRecipe::dummy(&PackageName::new("libogg").unwrap());
        ignored_ogg.rule = "ignore".into();

        let mut ignored_foo = CookRecipe::dummy(&PackageName::new("libfoo").unwrap());
        ignored_foo.rule = "ignore".into();

        let mut dependent = CookRecipe::dummy(&PackageName::new("libvorbis").unwrap());

        dependent.recipe.build = BuildRecipe::new(BuildKind::Custom {
            script: "make".to_string(),
        });

        dependent.recipe.build.dependencies = vec![
            PackageName::new("libogg").unwrap(),
            PackageName::new("libfoo").unwrap(),
        ];

        let err = validate_filesystem_rules(&[ignored_ogg, ignored_foo, dependent]).unwrap_err();

        let msg = format!("{err}");

        assert!(msg.contains("libogg"), "unexpected error: {msg}");
        assert!(msg.contains("libfoo"), "unexpected error: {msg}");
        assert!(msg.contains("libvorbis"), "unexpected error: {msg}");
    }
    #[test]
    fn ignore_required_by_dev_dep_is_rejected() {
        use crate::recipe::{BuildKind, BuildRecipe, CookRecipe, validate_filesystem_rules};

        let mut ignored = CookRecipe::dummy(&PackageName::new("libogg").unwrap());
        ignored.rule = "ignore".into();

        let mut dependent = CookRecipe::dummy(&PackageName::new("libvorbis").unwrap());
        dependent.recipe.build = BuildRecipe::new(BuildKind::Custom {
            script: "make".to_string(),
        });
        dependent.recipe.build.dev_dependencies = vec![PackageName::new("libogg").unwrap()];

        let err = validate_filesystem_rules(&[ignored, dependent]).unwrap_err();
        assert!(format!("{}", err).contains("libogg"));
    }

    #[test]
    fn ignore_leaf_is_allowed() {
        use crate::recipe::{BuildKind, BuildRecipe, CookRecipe, validate_filesystem_rules};

        // e.g. pruning `orbterm` from a metapackage: nothing references it.
        let mut ignored = CookRecipe::dummy(&PackageName::new("orbterm").unwrap());
        ignored.rule = "ignore".into();

        let mut meta = CookRecipe::dummy(&PackageName::new("desktop-minimal").unwrap());
        meta.recipe.build = BuildRecipe::new(BuildKind::None);
        meta.recipe.package.dependencies = vec![PackageName::new("orbital").unwrap()];

        assert!(validate_filesystem_rules(&[ignored, meta]).is_ok());
        assert!(validate_filesystem_rules(&[]).is_ok());
    }
}
