//! A v1 change can describe only migrations. Use the same Rust projection as
//! the authored readers, including their canonical SQL metadata. There is no
//! TypeScript program to compile, and an empty selection is not a migration.
use super::{Failure, ISO_MILLISECONDS, IndexingSemantics, load_config};
use crate::{index_record, index_v2_shared};
use semctx_index_publication::{
    IndexGitState, capture_index_git_state, capture_index_git_state_during_publication,
};
use semctx_index_write::{FirstIndexWorkspace, IndexGeneration, IndexSnapshot};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// Issued only after rebuilding the four persisted metadata records and
/// checking the stored facts against a clean, committed SQL observation.
pub(super) struct Replay {
    seal_hash: String,
    config_hash: String,
    plane_hash: String,
    paths: BTreeSet<String>,
}

impl Replay {
    pub(super) fn input_paths(&self) -> impl Iterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }

    pub(super) fn matches(&self, plane: &Value, config: &Value, seal: &Value) -> bool {
        use semctx_canonical::digest_canonical;
        config["version"] == 1
            && seal["sealHash"] == self.seal_hash
            && digest_canonical(config).as_ref().ok() == Some(&self.config_hash)
            && digest_canonical(plane).as_ref().ok() == Some(&self.plane_hash)
    }
}

pub(super) struct Inputs<'a> {
    pub root: &'a Path,
    pub config: &'a Value,
    pub git: &'a IndexGitState,
    pub semantics: &'a IndexingSemantics,
    pub model: &'a Value,
    pub sources: &'a Value,
}

impl Inputs<'_> {
    pub(super) fn replay(&self, seal: &Value) -> Result<Replay, Failure> {
        let at = seal["indexedAt"]
            .as_str()
            .ok_or("missing SQL index timestamp")?;
        let prepared = self.prepare(at)?;
        if prepared.seal != *seal {
            return Err("the authored SQL seal could not be reproduced".into());
        }
        index_record::check_rebuilt_index(self.root, &prepared)?;
        self.validate(None)?;
        let mut paths: BTreeSet<_> = self
            .semantics
            .versioned_paths()
            .map(str::to_owned)
            .collect();
        for file in self.sources["files"]
            .as_array()
            .ok_or("missing SQL files")?
        {
            paths.insert(
                file["relPath"]
                    .as_str()
                    .ok_or("missing SQL path")?
                    .to_owned(),
            );
        }
        Ok(Replay {
            paths,
            seal_hash: seal["sealHash"].as_str().ok_or("missing SQL seal")?.into(),
            config_hash: semctx_canonical::digest_canonical(self.config)?,
            plane_hash: seal["indexedPlaneAIndexSnapshotHash"]
                .as_str()
                .ok_or("missing SQL snapshot")?
                .into(),
        })
    }

    fn prepare(&self, at: &str) -> Result<semctx_sql_index::PreparedIndex, Failure> {
        let prepared = semctx_sql_index::reconstruct_authored_clean_index(
            self.root,
            self.sources,
            at,
            &index_v2_shared::tool_version().ok_or("missing tool version")?,
            self.model,
        )?;
        if self.sources["config"] != *self.config
            || self.git.head_commit.is_none()
            || !self.git.tracked_patch.is_empty()
            || prepared.seal["indexedHeadCommit"].as_str() != self.git.head_commit.as_deref()
            || prepared.seal["indexedSemanticModelHash"] != self.semantics.model_hash
        {
            return Err("clean SQL binding differs from the captured inputs".into());
        }
        Ok(prepared)
    }

    fn validate(&self, stage: Option<&Path>) -> Result<(), Failure> {
        semctx_sql_index::revalidate_ordinary_local(self.root, self.sources)?;
        self.semantics.require_current(self.root)?;
        if load_config(self.root)? != *self.config {
            return Err("SQL configuration changed during indexing".into());
        }
        let current = match stage {
            Some(stage) => capture_index_git_state_during_publication(self.root, stage),
            None => capture_index_git_state(self.root),
        }?;
        if current != *self.git {
            return Err("SQL Git inputs changed during indexing".into());
        }
        Ok(())
    }

    pub(super) fn publish(
        &self,
        anchor: &FirstIndexWorkspace,
        prior: Option<&IndexGeneration>,
        workers: Value,
    ) -> Result<Value, Failure> {
        index_record::require_sql_journals_absent(self.root)?;
        if prior.is_some_and(|generation| {
            generation
                .metadata()
                .contains_key("control_attestation_index_v1")
        }) {
            return Err("cannot replace an attested SQL index".into());
        }
        let at = time::OffsetDateTime::now_utc().format(ISO_MILLISECONDS)?;
        let prepared = self.prepare(&at)?;
        let payload = index_record::index_payload(&prepared, workers)?;
        let mut rows = prepared.rows;
        rows["metadata"] = json!(prepared.metadata);
        let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
        match prior {
            Some(prior) => anchor.replace_existing_if(prior, &snapshot, || self.validate(None))?,
            None => anchor.publish_first_if(&snapshot, |stage| self.validate(Some(stage)))?,
        }
        Ok(payload)
    }
}
