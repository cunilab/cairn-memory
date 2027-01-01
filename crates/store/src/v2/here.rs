//! Which memories count in a place. What a person may read is more: their other projects too. Those come
//! only from a search.

use super::Asker;
use crate::Result;
use cairn_core::v2::Origin;
use sqlx::PgConnection;
use std::collections::BTreeMap;

pub(super) struct Here {
    /// The project of the folder, or the one that a private chat is about.
    pub project: Option<String>,
    /// This project, its team, my own, this chat, and the library.
    pub spaces: Vec<String>,
    /// For whom a rule can be here: `main` or `worker`, the agent, and its role.
    roles: Vec<String>,
    pub branch: Option<String>,
}

impl Here {
    /// SQL for a memory `i` that counts here. `$1` are the spaces, `$2` is the project.
    pub const COUNTS: &str = "i.space_id = ANY($1) AND (i.only_project IS NULL OR i.only_project = $2) AND i.state = 'current'";

    pub async fn find(db: &mut PgConnection, who: &Asker) -> Result<Self> {
        let at = &who.at;
        let linked: Option<String> = match at.private() {
            true => {
                sqlx::query_scalar("SELECT linked_project FROM spaces WHERE space_id = ctx('chat')")
                    .fetch_optional(&mut *db)
                    .await?
                    .flatten()
            }
            false => None,
        };
        let project = at.project.clone().or(linked);
        let spaces = sqlx::query_scalar(
            "SELECT space_id FROM spaces
              WHERE space_id = ctx('chat') OR person_id = me() OR kind = 'library' OR project_id = $1
                 OR team_id = (SELECT team_id FROM projects WHERE project_id = $1) ORDER BY space_id",
        )
        .bind(&project)
        .fetch_all(&mut *db)
        .await?;
        let mut roles = vec![
            if at.origin == Origin::Person {
                "main"
            } else {
                "worker"
            }
            .to_owned(),
        ];
        roles.extend(at.agent.clone());
        roles.extend(at.role.clone());
        Ok(Self {
            project,
            spaces,
            roles,
            branch: at.branch.clone(),
        })
    }

    /// A rule without a role is for everybody.
    pub fn is_for(&self, role: Option<&str>) -> bool {
        role.is_none_or(|role| {
            self.roles
                .iter()
                .any(|mine| mine.eq_ignore_ascii_case(role))
        })
    }

    /// Since when each of them counts.
    pub async fn newest(
        &self,
        db: &mut PgConnection,
        codes: impl Iterator<Item = &str>,
    ) -> Result<BTreeMap<String, i64>> {
        let codes: Vec<&str> = codes.collect();
        if codes.is_empty() {
            return Ok(BTreeMap::new());
        }
        let rows: Vec<(String, i64)> = sqlx::query_as("SELECT code, (extract(epoch FROM counts_from) * 1e6)::bigint FROM items WHERE code = ANY($1)")
            .bind(&codes)
            .fetch_all(db)
            .await?;
        Ok(rows.into_iter().collect())
    }
}
