use super::*;
use git2::{DiffFormat, DiffOptions, StatusOptions};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Init {
    pub initial_branch: Option<String>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Status {
    #[serde(default)]
    pub ignored: bool,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Diff {
    #[serde(default)]
    pub staged: bool,
    /// Two local commits, incompatible with staged.
    pub revisions: Option<[String; 2]>,
    #[serde(default)]
    pub pathspec: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Paths {
    #[schemars(length(min = 1))]
    pub pathspec: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Commit {
    pub message: String,
    #[serde(default)]
    pub allow_empty: bool,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Merge {
    pub commit: Option<String>,
    #[serde(default)]
    pub ff_only: bool,
    #[serde(default)]
    pub no_ff: bool,
    #[serde(default)]
    pub no_commit: bool,
    #[serde(default)]
    pub no_edit: bool,
    pub message: Option<String>,
    #[serde(default, rename = "continue")]
    pub resume: bool,
    #[serde(default)]
    pub abort: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Operation {
    Init(Init),
    Status(Status),
    Diff(Diff),
    Add(Paths),
    Reset(Paths),
    Commit(Commit),
    Merge(Merge),
}

#[derive(Debug, Serialize, Deserialize, thiserror::Error)]
pub enum Failure {
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("Git operation may have partially completed, inspect the workspace before retrying")]
    Partial,
    #[error("repository state changed")]
    Changed,
    #[error("Git operation failed ({0})")]
    Git(String),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Unsupported(reason) => Self::Unsupported(reason.into()),
            Error::Invalid(reason) => Self::Invalid(reason.into()),
            Error::Partial(_) => Self::Partial,
            Error::Changed => Self::Changed,
            Error::Git(e) => Self::Git(format!("{:?}/{:?}", e.class(), e.code())),
            Error::Io(e) => Self::Git(e.kind().to_string()),
        }
    }
}

impl Operation {
    pub fn run(self, path: &Path) -> Result<Value> {
        if let Self::Init(input) = self {
            let repo = Checkout::init(path, input.initial_branch.as_deref())?;
            return Ok(json!({"head":repo.head_id()?.map(|id|id.to_string())}));
        }
        let mut repo = Checkout::open(path)?;
        match self {
            Self::Init(_) => unreachable!(),
            Self::Status(input) => repo.status(input.ignored),
            Self::Diff(input) => repo.diff(input),
            Self::Add(input) => {
                repo.add(&input.pathspec)?;
                Ok(json!({"staged":true}))
            }
            Self::Reset(input) => {
                repo.reset(&input.pathspec)?;
                Ok(json!({"reset":true}))
            }
            Self::Commit(input) => {
                Ok(json!({"commit":repo.commit(&input.message,input.allow_empty)?.to_string()}))
            }
            Self::Merge(input) => repo.merge_request(input),
        }
    }
}

const OUTPUT_LIMIT: usize = 128 * 1024;
impl Checkout {
    fn status(&self, ignored: bool) -> Result<Value> {
        let mut options = StatusOptions::new();
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .include_ignored(ignored);
        let mut files = Vec::new();
        let mut size = 0;
        let mut truncated = false;
        let index = self.0.index()?;
        for entry in self.0.statuses(Some(&mut options))?.iter() {
            let path = entry.path()?;
            let flags = entry.status();
            let mut file = json!({"path":path,"status":flags.iter_names().map(|(name,_)|name).collect::<Vec<_>>()});
            if flags.is_conflicted() {
                file["stages"] = json!([1, 2, 3].map(|stage| {
                    index
                        .get_path(Path::new(path), stage)
                        .map(|e| e.id.to_string())
                }));
            }
            size += file.to_string().len() + 1;
            if size > OUTPUT_LIMIT {
                truncated = true;
                break;
            }
            files.push(file);
        }
        let head = self.0.find_reference("HEAD")?;
        Ok(
            json!({"head":self.head_id()?.map(|id|id.to_string()),"branch":head.symbolic_target()?,"files":files,"truncated":truncated,"merging":self.0.state()==RepositoryState::Merge}),
        )
    }

    fn diff(&self, input: Diff) -> Result<Value> {
        let mut options = DiffOptions::new();
        if !input.pathspec.is_empty() {
            paths(&input.pathspec)?;
            for p in input.pathspec {
                options.pathspec(p);
            }
        }
        let diff = match (input.staged, input.revisions) {
            (true, Some(_)) => return Err(Error::Invalid("staged with revisions")),
            (false, Some([a, b])) => {
                let tree = |rev: &str| self.0.revparse_single(rev)?.peel_to_commit()?.tree();
                self.0
                    .diff_tree_to_tree(Some(&tree(&a)?), Some(&tree(&b)?), Some(&mut options))?
            }
            (true, None) => {
                let head = self.head()?.map(|c| c.tree()).transpose()?;
                self.0
                    .diff_tree_to_index(head.as_ref(), None, Some(&mut options))?
            }
            (false, None) => self.0.diff_index_to_workdir(None, Some(&mut options))?,
        };
        let mut bytes = Vec::new();
        let mut truncated = false;
        let result = diff.print(DiffFormat::Patch, |_, _, line| {
            if bytes.len() + line.content().len() + 1 > OUTPUT_LIMIT {
                truncated = true;
                return false;
            }
            if matches!(line.origin(), '+' | '-' | ' ') {
                bytes.push(line.origin() as u8);
            }
            bytes.extend_from_slice(line.content());
            true
        });
        if !truncated {
            result?;
        }
        Ok(json!({"diff":String::from_utf8_lossy(&bytes),"truncated":truncated}))
    }

    fn merge_request(&mut self, input: Merge) -> Result<Value> {
        if input.abort || input.resume {
            if input.abort && input.resume
                || input.commit.is_some()
                || input.message.is_some()
                || input.no_edit
                || input.no_ff
                || input.ff_only
                || input.no_commit
            {
                return Err(Error::Invalid("continue/abort must be used alone"));
            }
            if input.abort {
                self.abort_merge()?;
                return Ok(json!({"status":"aborted"}));
            }
            return Ok(json!({"status":"committed","commit":self.continue_merge()?.to_string()}));
        }
        let mode = match (input.no_ff, input.ff_only) {
            (true, true) => return Err(Error::Invalid("no_ff with ff_only")),
            (true, false) => MergeMode::NoFastForward,
            (false, true) => MergeMode::FastForwardOnly,
            _ => MergeMode::Default,
        };
        let revision = input.commit.ok_or(Error::Invalid("missing commit"))?;
        Ok(
            match self.merge(&revision, mode, input.no_commit, input.message.as_deref())? {
                MergeOutcome::UpToDate => json!({"status":"up-to-date"}),
                MergeOutcome::FastForward(id) => {
                    json!({"status":"fast-forward","commit":id.to_string()})
                }
                MergeOutcome::Committed(id) => {
                    json!({"status":"committed","commit":id.to_string()})
                }
                MergeOutcome::Conflicted => json!({"status":"conflicted"}),
                MergeOutcome::Pending => json!({"status":"in-progress"}),
            },
        )
    }
}
