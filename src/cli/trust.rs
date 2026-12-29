use crate::trust::{self, TrustStore};
use crate::{Result, env, extra_configs};
use jdx_err::bail;
use std::path::{Path, PathBuf};

/// Let a project start its daemons automatically
#[derive(Debug, usage_rs::Args)]
#[usage(
    verbatim_doc_comment,
    long_about = "\
Let a project start its daemons automatically

Entering a directory starts the daemons its pitchfork.toml marks with
`auto = [\"start\"]`, but only in projects you have trusted, since a cloned
repository could otherwise run commands as soon as you `cd` into it. Trust
applies to the pitchfork.toml files of one directory, whatever they contain
later, and to the same directory in the repository's git worktrees. It does
not extend to projects in subdirectories.

Commands such as `pitchfork start` work in any project, trusted or not.

Examples:

    pitchfork trust                 Trust the project in this directory
    pitchfork trust ~/src/api       Trust another project
    pitchfork trust --show          Show which projects here are trusted
    pitchfork trust --untrust       Stop trusting the project"
)]
pub struct Trust {
    /// Project directories (default: the nearest project at or above the
    /// current directory)
    #[usage(value_name = "DIR")]
    dirs: Vec<PathBuf>,
    /// Stop trusting the projects
    #[usage(long, conflicts = "show")]
    untrust: bool,
    /// Show whether the projects that apply to a directory are trusted
    #[usage(long)]
    show: bool,
}

impl Trust {
    pub async fn run(&self) -> Result<()> {
        if self.show {
            return self.show();
        }
        for dir in self.project_dirs()? {
            let shown = trust::display(&dir);
            if self.untrust {
                match trust::untrust(&dir)? {
                    None => println!("{shown} is not trusted"),
                    Some(main) => println!(
                        "{shown} is still trusted as a worktree of {}",
                        trust::display(&main)
                    ),
                }
            } else {
                trust::trust(&dir)?;
                println!(
                    "trusted {shown}; its `auto = [\"start\"]` daemons start when you next enter it"
                );
            }
        }
        if !self.untrust {
            self.warn_about_parents()?;
        }
        Ok(())
    }

    fn show(&self) -> Result<()> {
        let store = TrustStore::load()?;
        for dir in self.dirs_or_cwd() {
            let projects = trust::projects_above(&extra_configs::normalize(&dir));
            if projects.is_empty() {
                println!("no projects to trust in {}", trust::display(&dir));
            }
            for project in projects {
                let status = if store.trusts(&project) {
                    "trusted"
                } else {
                    "untrusted"
                };
                println!("{}: {status}", trust::display(&project));
            }
        }
        Ok(())
    }

    /// A project below an untrusted one still starts nothing.
    fn warn_about_parents(&self) -> Result<()> {
        let store = TrustStore::load()?;
        for dir in self.project_dirs()? {
            for parent in trust::projects_above(&dir) {
                if !store.trusts(&parent) {
                    warn!(
                        "{} is above {} and not trusted, so daemons there do not start \
                         automatically until you trust it too",
                        trust::display(&parent),
                        trust::display(&dir)
                    );
                }
            }
        }
        Ok(())
    }

    fn dirs_or_cwd(&self) -> Vec<PathBuf> {
        if self.dirs.is_empty() {
            vec![env::CWD.clone()]
        } else {
            self.dirs.clone()
        }
    }

    fn project_dirs(&self) -> Result<Vec<PathBuf>> {
        if self.dirs.is_empty() {
            let cwd = extra_configs::normalize(&env::CWD);
            return match trust::projects_above(&cwd).pop() {
                Some(dir) => Ok(vec![dir]),
                None => {
                    bail!("no pitchfork.toml in {} or above it", trust::display(&cwd));
                }
            };
        }
        self.dirs.iter().map(|dir| self.named_dir(dir)).collect()
    }

    fn named_dir(&self, path: &Path) -> Result<PathBuf> {
        let normalized = extra_configs::normalize(path);
        // A project that is gone can still be taken off the list.
        if !self.untrust && normalized.is_file() {
            bail!(
                "{} is a file; name the project directory{}",
                trust::display(path),
                trust::project_dir_of(&normalized)
                    .map(|dir| format!(", {}", trust::display(dir)))
                    .unwrap_or_default()
            );
        }
        // A `.config` directory holds the configuration of the one above it.
        let config = ["pitchfork.toml", "pitchfork.local.toml"]
            .map(|name| normalized.join(name))
            .into_iter()
            .find(|path| path.exists());
        let project = config
            .as_deref()
            .and_then(trust::project_dir_of)
            .unwrap_or(&normalized);
        if self.untrust {
            return Ok(project.to_path_buf());
        }
        if !trust::projects_above(&normalized)
            .iter()
            .any(|dir| dir == project)
        {
            bail!("no pitchfork.toml in {}", trust::display(path));
        }
        Ok(project.to_path_buf())
    }
}
