//! Project-neutral window-title templating.
//!
//! The real title lives in a user-configurable template (settings
//! `window_title_format`) that references variables like `${filePath}` and
//! `${branch}`. Resolving those variables requires `Project`/git/remote state,
//! so that lookup belongs to the assembly layer. What is genuinely neutral —
//! and shared verbatim with Zed so a substituted app gets the exact same
//! placeholder syntax — is the template parser and the renderer that joins the
//! resolved segments. `WindowTitleContext` is the hand-off point: the assembly
//! layer fills it from its own project, then calls [`render_window_title_format`].

/// Which optional window-title variables the active template actually references,
/// so the assembly layer can skip expensive lookups (git, remote) when unused.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowTitleNeeds {
    pub file_path: bool,
    pub relative_path: bool,
    pub file_stem: bool,
    pub remote: bool,
    pub app_name: bool,
    pub branch: bool,
}

impl WindowTitleNeeds {
    pub fn from_template(template: &str) -> Self {
        Self {
            file_path: template.contains("${filePath}"),
            relative_path: template.contains("${relativePath}"),
            file_stem: template.contains("${fileStem}"),
            remote: template.contains("${remoteName}") || template.contains("${remoteHost}"),
            app_name: template.contains("${appName}"),
            branch: template.contains("${branch}"),
        }
    }
}

/// The resolved values a template can interpolate. The assembly layer fills this
/// from its project; every field is already a plain string so core stays
/// project-free.
#[derive(Default, Debug, Clone)]
pub struct WindowTitleContext {
    pub project_name: String,
    pub file_name: Option<String>,
    pub file_path: Option<String>,
    pub relative_path: Option<String>,
    pub file_stem: Option<String>,
    pub remote_name: Option<String>,
    pub remote_host: Option<String>,
    pub app_name: &'static str,
    pub branch: Option<String>,
}

impl WindowTitleContext {
    pub fn value_for(&self, variable: &str) -> Option<&str> {
        match variable {
            "projectName" => Some(self.project_name.as_str()),
            "fileName" => self.file_name.as_deref(),
            "filePath" => self.file_path.as_deref(),
            "relativePath" => self.relative_path.as_deref(),
            "fileStem" => self.file_stem.as_deref(),
            "remoteName" => self.remote_name.as_deref(),
            "remoteHost" => self.remote_host.as_deref(),
            "appName" => Some(self.app_name),
            "branch" => self.branch.as_deref(),
            // Unknown placeholders collapse like missing values so imported and
            // native templates follow the same rendering rules.
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowTitleTemplatePart<'a> {
    Literal(&'a str),
    Variable(&'a str),
    Separator,
}

pub fn parse_window_title_format(template: &str) -> Vec<WindowTitleTemplatePart<'_>> {
    let mut parts = Vec::new();
    let mut start = 0;

    // Keep this placeholder scan in sync with the importer in
    // settings/src/vscode_import.rs.
    while let Some(offset) = template[start..].find("${") {
        let variable_start = start + offset;
        if variable_start > start {
            parts.push(WindowTitleTemplatePart::Literal(
                &template[start..variable_start],
            ));
        }

        let content_start = variable_start + 2;
        let Some(content_end_offset) = template[content_start..].find('}') else {
            parts.push(WindowTitleTemplatePart::Literal(
                &template[variable_start..],
            ));
            return parts;
        };

        let content_end = content_start + content_end_offset;
        let variable = &template[content_start..content_end];
        if variable == "separator" {
            parts.push(WindowTitleTemplatePart::Separator);
        } else {
            parts.push(WindowTitleTemplatePart::Variable(variable));
        }

        start = content_end + 1;
    }

    if start < template.len() {
        parts.push(WindowTitleTemplatePart::Literal(&template[start..]));
    }

    parts
}

pub fn render_window_title_format(
    template: &str,
    separator: &str,
    context: &WindowTitleContext,
) -> String {
    let parts = parse_window_title_format(template);
    let mut segments = Vec::new();
    let mut current_segment = String::new();

    for part in parts {
        match part {
            WindowTitleTemplatePart::Literal(text) => current_segment.push_str(text),
            WindowTitleTemplatePart::Variable(variable) => {
                if let Some(value) = context.value_for(variable) {
                    current_segment.push_str(value);
                }
            }
            WindowTitleTemplatePart::Separator => {
                if !current_segment.is_empty() {
                    segments.push(std::mem::take(&mut current_segment));
                }
            }
        }
    }

    if !current_segment.is_empty() {
        segments.push(current_segment);
    }

    segments.join(separator)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_flags_only_referenced_variables() {
        let needs = WindowTitleNeeds::from_template("${activeRelativePath} ${branch}");
        assert!(needs.branch);
        assert!(!needs.file_path);
        assert!(!needs.remote);
    }

    #[test]
    fn parse_splits_literals_variables_and_separator() {
        assert_eq!(
            parse_window_title_format("a${projectName}${separator}b"),
            vec![
                WindowTitleTemplatePart::Literal("a"),
                WindowTitleTemplatePart::Variable("projectName"),
                WindowTitleTemplatePart::Separator,
                WindowTitleTemplatePart::Literal("b"),
            ]
        );
    }

    #[test]
    fn unterminated_placeholder_stays_literal() {
        assert_eq!(
            parse_window_title_format("x${oops"),
            vec![
                WindowTitleTemplatePart::Literal("x"),
                WindowTitleTemplatePart::Literal("${oops"),
            ]
        );
    }

    #[test]
    fn render_omits_empty_segments_and_joins_with_separator() {
        let context = WindowTitleContext {
            project_name: "zed".into(),
            // file_name is None, so its segment collapses to empty and is skipped.
            ..Default::default()
        };
        assert_eq!(
            render_window_title_format(
                "${projectName}${separator}${fileName}${separator}tail",
                " - ",
                &context
            ),
            "zed - tail"
        );
    }

    #[test]
    fn unknown_variables_collapse_like_missing_ones() {
        let context = WindowTitleContext {
            project_name: "proj".into(),
            ..Default::default()
        };
        assert_eq!(
            render_window_title_format("${nope}${projectName}", " ", &context),
            "proj"
        );
    }
}
