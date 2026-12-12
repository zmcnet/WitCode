//! Isolated `git` subprocess plumbing for shadow checkpoints.
//!
//! Every command runs with a cleared Git environment (decision 0011 §3) so a
//! caller's `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE`/object directory cannot
//! redirect a checkpoint into the user's repository. User/system Git config is
//! replaced with an empty file; repository-local hooks are pointed at an empty
//! directory. Pathspecs are always literal.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::CheckpointError;

/// Environment variables that could redirect Git away from the shadow repo.
const CLEARED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_CONFIG",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_CONFIG_COUNT",
    "GIT_ATTR_NOSYSTEM",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
    "GIT_DEFAULT_HASH",
    "GIT_TEMPLATE_DIR",
    "GIT_ICASE_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_LITERAL_PATHSPECS",
];

const AUTHOR_NAME: &str = "WitCode";
const AUTHOR_EMAIL: &str = "checkpoint@witcode.invalid";

/// Outcome of one Git invocation.
#[derive(Debug)]
pub(super) struct GitOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs Git against one shadow repository and one workspace.
#[derive(Debug)]
pub(super) struct ShadowGit {
    git_dir: PathBuf,
    work_tree: PathBuf,
    empty_config: PathBuf,
    no_hooks: PathBuf,
}

impl ShadowGit {
    pub(super) fn new(git_dir: PathBuf, work_tree: PathBuf) -> Self {
        let empty_config = git_dir.join("witcode").join("empty-gitconfig");
        let no_hooks = git_dir.join("witcode").join("no-hooks");
        Self {
            git_dir,
            work_tree,
            empty_config,
            no_hooks,
        }
    }

    /// Creates the shadow bare repository when absent and verifies an existing
    /// one. A non-empty directory that is not a Git repository is rejected
    /// instead of overwritten.
    pub(super) fn ensure_repo(&self) -> Result<(), CheckpointError> {
        let existed = self.git_dir.exists();
        std::fs::create_dir_all(&self.git_dir)?;
        std::fs::create_dir_all(&self.no_hooks)?;
        if !self.empty_config.is_file() {
            std::fs::write(&self.empty_config, b"")?;
        }

        if self.git_dir.join("HEAD").is_file() && self.git_dir.join("objects").is_dir() {
            return Ok(());
        }

        if existed {
            for entry in std::fs::read_dir(&self.git_dir)? {
                let entry = entry?;
                if entry.file_name() != "witcode" {
                    return Err(CheckpointError::InvalidShadowRepo(self.git_dir.clone()));
                }
            }
        }

        let mut command = Command::new("git");
        command
            .arg("init")
            .arg("--bare")
            .arg("--quiet")
            .arg("--initial-branch=main")
            .arg(&self.git_dir);
        self.isolate(&mut command);
        let output = self.run(&mut command, "git init")?;
        if !output.success {
            return Err(git_failure("git init", output));
        }
        Ok(())
    }

    /// Workspace `HEAD`, or `None` for a workspace without a Git work tree and
    /// for an unborn branch.
    pub(super) fn workspace_head(&self) -> Result<Option<String>, CheckpointError> {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.work_tree)
            .arg("-c")
            .arg(format!("safe.directory={}", git_path(&self.work_tree)))
            .arg("rev-parse")
            .arg("--is-inside-work-tree");
        self.isolate(&mut command);
        let output = self.run(&mut command, "git rev-parse --is-inside-work-tree")?;
        if !output.success || output.stdout.trim() != "true" {
            return Ok(None);
        }

        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.work_tree)
            .arg("-c")
            .arg(format!("safe.directory={}", git_path(&self.work_tree)))
            .arg("rev-parse")
            .arg("--verify")
            .arg("--quiet")
            .arg("HEAD");
        self.isolate(&mut command);
        let output = self.run(&mut command, "git rev-parse --verify HEAD")?;
        if !output.success {
            // Unborn branch or a repository without a resolvable HEAD.
            return Ok(None);
        }
        let head = output.stdout.trim();
        if !is_git_hash(head) {
            return Err(CheckpointError::GitCommand {
                command: "git rev-parse --verify HEAD".to_owned(),
                code: output.code,
                stderr: format!("unexpected HEAD value {head:?}"),
            });
        }
        Ok(Some(head.to_owned()))
    }

    /// Writes one raw file byte stream as a blob, bypassing clean filters.
    pub(super) fn hash_blob(&self, bytes: &[u8]) -> Result<String, CheckpointError> {
        let mut command = self.shadow_command();
        command
            .arg("hash-object")
            .arg("-w")
            .arg("--no-filters")
            .arg("--stdin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(spawn_error)?;
        {
            let mut stdin = child.stdin.take().ok_or_else(|| {
                CheckpointError::GitUnavailable("git hash-object stdin unavailable".to_owned())
            })?;
            stdin.write_all(bytes)?;
        }
        let output = child.wait_with_output()?;
        let out = GitOutput {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        };
        if !out.success {
            return Err(git_failure("git hash-object", out));
        }
        if !is_git_hash(&out.stdout) {
            return Err(CheckpointError::GitCommand {
                command: "git hash-object".to_owned(),
                code: out.code,
                stderr: format!("unexpected blob id {:?}", out.stdout),
            });
        }
        Ok(out.stdout)
    }

    /// Adds/updates one index entry pointing at an already-written blob.
    pub(super) fn add_to_index(
        &self,
        mode: &str,
        blob: &str,
        path: &Path,
    ) -> Result<(), CheckpointError> {
        let mut command = self.shadow_command();
        command
            .arg("update-index")
            .arg("--add")
            .arg("--replace")
            .arg("--cacheinfo")
            .arg(mode)
            .arg(blob)
            .arg(git_path(path));
        let output = self.run(&mut command, "git update-index")?;
        if !output.success {
            return Err(git_failure("git update-index", output));
        }
        Ok(())
    }

    /// Creates an empty index when a checkpoint has no files.
    pub(super) fn ensure_index(&self) -> Result<(), CheckpointError> {
        if self.git_dir.join("index").is_file() {
            return Ok(());
        }
        let mut command = self.shadow_command();
        command.arg("read-tree").arg("--empty");
        let output = self.run(&mut command, "git read-tree --empty")?;
        if !output.success {
            return Err(git_failure("git read-tree --empty", output));
        }
        Ok(())
    }

    pub(super) fn write_tree(&self) -> Result<String, CheckpointError> {
        let mut command = self.shadow_command();
        command.arg("write-tree");
        let output = self.run(&mut command, "git write-tree")?;
        if !output.success {
            return Err(git_failure("git write-tree", output));
        }
        Ok(output.stdout.trim().to_owned())
    }

    /// Current tip of the shadow repository's `refs/heads/main`.
    pub(super) fn main_ref(&self) -> Result<Option<String>, CheckpointError> {
        let mut command = self.shadow_command();
        command
            .arg("rev-parse")
            .arg("--verify")
            .arg("--quiet")
            .arg("refs/heads/main");
        let output = self.run(&mut command, "git rev-parse refs/heads/main")?;
        if !output.success {
            return Ok(None);
        }
        Ok(Some(output.stdout.trim().to_owned()))
    }

    pub(super) fn commit_tree(
        &self,
        tree: &str,
        parent: Option<&str>,
        message: &str,
    ) -> Result<String, CheckpointError> {
        let mut command = self.shadow_command();
        command.arg("commit-tree").arg(tree);
        if let Some(parent) = parent {
            command.arg("-p").arg(parent);
        }
        command.arg("-m").arg(message);
        command
            .env("GIT_AUTHOR_NAME", AUTHOR_NAME)
            .env("GIT_AUTHOR_EMAIL", AUTHOR_EMAIL)
            .env("GIT_COMMITTER_NAME", AUTHOR_NAME)
            .env("GIT_COMMITTER_EMAIL", AUTHOR_EMAIL);
        let output = self.run(&mut command, "git commit-tree")?;
        if !output.success {
            return Err(git_failure("git commit-tree", output));
        }
        let commit = output.stdout.trim().to_owned();
        if !is_git_hash(&commit) {
            return Err(CheckpointError::GitCommand {
                command: "git commit-tree".to_owned(),
                code: output.code,
                stderr: format!("unexpected commit id {commit:?}"),
            });
        }
        Ok(commit)
    }

    /// Compare-and-swap update of `refs/heads/main`.
    pub(super) fn update_main_ref(
        &self,
        commit: &str,
        expected_old: Option<&str>,
    ) -> Result<(), CheckpointError> {
        let mut command = self.shadow_command();
        command.arg("update-ref").arg("refs/heads/main");
        command.arg(commit);
        if let Some(old) = expected_old {
            command.arg(old);
        } else {
            command.arg("");
        }
        let output = self.run(&mut command, "git update-ref")?;
        if !output.success {
            return Err(git_failure("git update-ref", output));
        }
        Ok(())
    }

    pub(super) fn commit_exists(&self, commit: &str) -> Result<bool, CheckpointError> {
        let mut command = self.shadow_command();
        command
            .arg("cat-file")
            .arg("-e")
            .arg(format!("{commit}^{{commit}}"));
        let output = self.run(&mut command, "git cat-file -e")?;
        Ok(output.success)
    }

    /// Restores paths from `commit` into the workspace.
    pub(super) fn checkout(&self, commit: &str, paths: &[PathBuf]) -> Result<(), CheckpointError> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut command = self.shadow_command();
        command.arg("checkout").arg(commit).arg("--");
        for path in paths {
            command.arg(git_path(path));
        }
        let output = self.run(&mut command, "git checkout")?;
        if !output.success {
            return Err(git_failure("git checkout", output));
        }
        Ok(())
    }

    fn shadow_command(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(&self.work_tree)
            .arg("-c")
            .arg(format!("safe.directory={}", git_path(&self.git_dir)))
            .arg("-c")
            .arg("core.autocrlf=false")
            .arg("-c")
            .arg("core.safecrlf=false")
            .arg("-c")
            .arg("gc.auto=0")
            .arg("-c")
            .arg(format!("core.hooksPath={}", git_path(&self.no_hooks)))
            .current_dir(&self.work_tree);
        self.isolate(&mut command);
        command
    }

    fn isolate(&self, command: &mut Command) {
        for key in CLEARED_ENV {
            command.env_remove(key);
        }
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &self.empty_config)
            .env("GIT_CONFIG_COUNT", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("GIT_PAGER", "cat");
    }

    /// Runs Git and returns its output, including a non-zero exit status.
    ///
    /// Callers that treat every non-zero status as an error call
    /// [`git_failure`] themselves; probe commands (`rev-parse --verify`,
    /// `cat-file -e`) need the status.
    fn run(&self, command: &mut Command, _label: &str) -> Result<GitOutput, CheckpointError> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = command.output().map_err(spawn_error)?;
        Ok(GitOutput {
            success: output.status.success(),
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

fn spawn_error(err: std::io::Error) -> CheckpointError {
    if err.kind() == std::io::ErrorKind::NotFound {
        CheckpointError::GitUnavailable("`git` was not found on PATH".to_owned())
    } else {
        CheckpointError::Io(err)
    }
}

fn git_failure(label: &str, output: GitOutput) -> CheckpointError {
    CheckpointError::GitCommand {
        command: label.to_owned(),
        code: output.code,
        stderr: if output.stderr.is_empty() {
            output.stdout
        } else {
            output.stderr
        },
    }
}

/// Renders a path for Git arguments (forward slashes, lossy for non-UTF-8).
pub(super) fn git_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(super) fn is_git_hash(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
pub(super) fn isolated_environment(command: &Command) -> Vec<(String, Option<String>)> {
    command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect()
}

#[cfg(test)]
pub(super) fn test_isolation_command(git_dir: &Path, work_tree: &Path) -> Command {
    ShadowGit::new(git_dir.to_path_buf(), work_tree.to_path_buf()).shadow_command()
}

#[cfg(test)]
pub(super) fn test_cleared_env_keys() -> &'static [&'static str] {
    CLEARED_ENV
}
