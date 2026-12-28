use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env, fs,
    path::{Path, PathBuf},
};

use pkg::{Package, PackageName};

use crate::{
    recipe::CookRecipe,
    staged_pkg,
    web::html::{generate_html_index, generate_html_pkg},
};

pub mod html;
pub mod search;

#[derive(Clone)]
pub struct CliWebConfig {
    /// path relative to cwd dir to generate web files
    out_dir: PathBuf,
    /// absolute url to repo (not the web) instead of "/repo"
    repo_url: String,
    /// this repository build url
    this_repo: String,
}

impl CliWebConfig {
    pub fn parse_args() -> Option<CliWebConfig> {
        if env::var("COOKBOOK_WEB").ok().as_deref() != Some("true") {
            return None;
        }
        let Ok(pwd) = env::current_dir() else {
            return None;
        };

        Some(CliWebConfig {
            repo_url: env::var("COOKBOOK_WEB_REPO_URL")
                .ok()
                .unwrap_or("/repo".to_string()),
            out_dir: pwd.join(
                env::var("COOKBOOK_WEB_OUT_DIR")
                    .ok()
                    .unwrap_or("web".to_string()),
            ),
            // TODO: Hardcoded URL, maybe get this remote-url next time
            this_repo: "https://gitlab.redox-os.org/redox-os/redox".to_string(),
        })
    }
}

const CSS: &str = include_str!("./web/style.css");
const FILES: &str = include_str!("./web/files.html");

pub fn generate_web(all_packages: &Vec<String>, config: &CliWebConfig) {
    let repo_path = &config.out_dir.join(redoxer::target());
    if !repo_path.is_dir() {
        fs::create_dir_all(repo_path).unwrap();
    }

    let mut valid_packages = Vec::new();
    let mut dependents_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut files_map: BTreeMap<String, String> = BTreeMap::new();

    for package_name in all_packages {
        let Ok(package_name) = PackageName::new(package_name) else {
            continue;
        };
        let Some(recipe_path) = staged_pkg::find(package_name.name()) else {
            continue;
        };
        let Ok(mut package) = staged_pkg::from_path(recipe_path, false, package_name.suffix())
        else {
            // TODO: report failed build
            continue;
        };
        let Ok(mut recipe) = CookRecipe::from_path(recipe_path, true, false) else {
            continue;
        };

        for dep in &package.depends {
            dependents_map
                .entry(dep.to_string())
                .or_default()
                .insert(package.name.to_string());
        }

        // TODO: temporary bug fix in the suffix lost
        package.name = package_name.clone();
        // CookRecipe::from_path always have no suffix
        recipe.name = package_name;

        valid_packages.push((package, recipe));
    }

    for (package, recipe) in &valid_packages {
        let dependents = dependents_map
            .get(package.name.as_str())
            .cloned()
            .unwrap_or_default();

        let stage_files_path = recipe.stage_paths().0.with_added_extension("files");
        let stage_files = fs::read_to_string(stage_files_path).ok();

        let html_path = repo_path.join(format!("{}.html", package.name.as_str()));

        generate_html_pkg(
            package,
            recipe,
            &dependents.into_iter().collect(),
            &stage_files,
            &html_path,
            config,
        );

        if let Some(file_map) = stage_files {
            files_map.insert(package.name.to_string(), file_map);
        }
    }

    let mut grouped_packages: BTreeMap<String, Vec<&(Package, CookRecipe)>> = BTreeMap::new();

    for item in &valid_packages {
        let category = get_category(&item.1.dir);
        grouped_packages.entry(category).or_default().push(item);
    }

    let index_path = repo_path.join("index.html");
    let style_path = repo_path.join("style.css");
    generate_html_index(grouped_packages, &index_path, config);
    fs::write(style_path, CSS).expect("Failed to write style.css");

    let mut index_files = search::FileIndexBuilder::new();
    for (package, files) in &files_map {
        index_files.parse(package, files);
    }
    let files_json = repo_path.join("files.json");
    index_files
        .write(&files_json)
        .expect("Failed to write files.json");
    let files_path = repo_path.join("files.html");
    fs::write(files_path, FILES).expect("Failed to write files.html");
}

pub(crate) fn get_category(dir: &Path) -> String {
    let Some(category) = dir.parent().map(|p| p.display().to_string()) else {
        return "uncategorized".to_string();
    };
    category["recipes/".len()..].to_string()
}
