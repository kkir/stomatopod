//! `stoma sql …` (read-only SQL over one source) and `stoma queries …`
//! (saved, named SQL).

use std::{io::Read, path::PathBuf};

use clap::{Subcommand, ValueEnum};
use serde_json::Value;

use crate::client::ApiClient;

#[derive(Clone, Copy, Default, ValueEnum)]
pub enum OutputFormat {
    /// The full API response as JSON.
    #[default]
    Json,
    /// An aligned text table.
    Table,
    /// CSV with a header row.
    Csv,
}

#[derive(clap::Args)]
pub struct SqlArgs {
    /// Source ULID or domain.
    #[arg(long)]
    pub site: String,
    /// The SQL. Use `-` to read it from stdin, or pass --file.
    #[arg(required_unless_present = "file")]
    pub sql: Option<String>,
    /// Read the SQL from a file.
    #[arg(long, conflicts_with = "sql")]
    pub file: Option<PathBuf>,
    /// Most rows to return (1 to 10,000; server default 1,000).
    #[arg(long)]
    pub limit: Option<usize>,
    #[arg(long, value_enum, default_value_t)]
    pub format: OutputFormat,
}

#[derive(Subcommand)]
pub enum QueriesCommand {
    /// List saved queries for a source.
    List {
        #[arg(long)]
        site: String,
    },
    /// Show one saved query.
    Show {
        #[arg(long)]
        site: String,
        name: String,
    },
    /// Create or replace a saved query.
    Save {
        #[arg(long)]
        site: String,
        /// Letters, digits, '.', '_' and '-'.
        name: String,
        /// The SQL. Use `-` for stdin, or pass --file.
        #[arg(required_unless_present = "file")]
        sql: Option<String>,
        #[arg(long, conflicts_with = "sql")]
        file: Option<PathBuf>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Run a saved query.
    Run {
        #[arg(long)]
        site: String,
        name: String,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long, value_enum, default_value_t)]
        format: OutputFormat,
    },
    /// Delete a saved query.
    Delete {
        #[arg(long)]
        site: String,
        name: String,
    },
}

fn read_sql(sql: Option<&str>, file: Option<&PathBuf>) -> anyhow::Result<String> {
    let text = match (sql, file) {
        (_, Some(path)) => std::fs::read_to_string(path)?,
        (Some("-"), None) => {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            s
        }
        (Some(s), None) => s.to_string(),
        (None, None) => anyhow::bail!("pass the SQL as an argument, `-` for stdin, or --file"),
    };
    if text.trim().is_empty() {
        anyhow::bail!("the SQL is empty");
    }
    Ok(text)
}

pub async fn run_sql(args: &SqlArgs, client: &ApiClient) -> anyhow::Result<()> {
    let sql = read_sql(args.sql.as_deref(), args.file.as_ref())?;
    let mut body = serde_json::json!({ "sql": sql });
    if let Some(l) = args.limit {
        body["limit"] = l.into();
    }
    let result: Value = client
        .post(&format!("/api/v1/sources/{}/sql", args.site), &body)
        .await?;
    print!("{}", render(&result, args.format));
    Ok(())
}

pub async fn run_queries(cmd: &QueriesCommand, client: &ApiClient) -> anyhow::Result<()> {
    let base = |site: &str| format!("/api/v1/sources/{site}/queries");
    match cmd {
        QueriesCommand::List { site } => {
            let v: Value = client.get(&base(site)).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        QueriesCommand::Show { site, name } => {
            let v: Value = client.get(&format!("{}/{name}", base(site))).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        QueriesCommand::Save {
            site,
            name,
            sql,
            file,
            description,
        } => {
            let sql = read_sql(sql.as_deref(), file.as_ref())?;
            let body = serde_json::json!({ "sql": sql, "description": description });
            let v: Value = client.put(&format!("{}/{name}", base(site)), &body).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        QueriesCommand::Run {
            site,
            name,
            limit,
            format,
        } => {
            let body = match limit {
                Some(l) => serde_json::json!({ "limit": l }),
                None => serde_json::json!({}),
            };
            let v: Value = client
                .post(&format!("{}/{name}/run", base(site)), &body)
                .await?;
            print!("{}", render(&v, *format));
        }
        QueriesCommand::Delete { site, name } => {
            client.delete(&format!("{}/{name}", base(site))).await?;
            println!("{}", serde_json::json!({ "deleted": name }));
        }
    }
    Ok(())
}

fn column_names(result: &Value) -> Vec<String> {
    result["columns"]
        .as_array()
        .map(|cols| {
            cols.iter()
                .filter_map(|c| c["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn cell(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Render a SQL result in the chosen format (always ends with a newline).
pub fn render(result: &Value, format: OutputFormat) -> String {
    let cols = column_names(result);
    let empty = Vec::new();
    let rows = result["rows"].as_array().unwrap_or(&empty);
    let table: Vec<Vec<String>> = rows
        .iter()
        .map(|r| cols.iter().map(|c| cell(r.get(c))).collect())
        .collect();
    let mut out = String::new();
    match format {
        OutputFormat::Json => {
            out.push_str(&serde_json::to_string_pretty(result).unwrap_or_default());
            out.push('\n');
        }
        OutputFormat::Csv => {
            out.push_str(
                &cols
                    .iter()
                    .map(|c| csv_field(c))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            out.push('\n');
            for row in &table {
                out.push_str(
                    &row.iter()
                        .map(|c| csv_field(c))
                        .collect::<Vec<_>>()
                        .join(","),
                );
                out.push('\n');
            }
        }
        OutputFormat::Table => {
            let widths: Vec<usize> = cols
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    table
                        .iter()
                        .map(|r| r[i].chars().count())
                        .chain([c.chars().count()])
                        .max()
                        .unwrap_or(0)
                })
                .collect();
            let line = |cells: &[String]| -> String {
                cells
                    .iter()
                    .zip(&widths)
                    .map(|(c, w)| format!("{c:<w$}"))
                    .collect::<Vec<_>>()
                    .join("  ")
                    .trim_end()
                    .to_string()
            };
            out.push_str(&line(&cols));
            out.push('\n');
            out.push_str(
                &widths
                    .iter()
                    .map(|w| "-".repeat(*w))
                    .collect::<Vec<_>>()
                    .join("  "),
            );
            out.push('\n');
            for row in &table {
                out.push_str(&line(row));
                out.push('\n');
            }
            let n = table.len();
            let more = if result["truncated"].as_bool() == Some(true) {
                ", more rows not shown (raise --limit)"
            } else {
                ""
            };
            out.push_str(&format!(
                "({n} row{}{more})\n",
                if n == 1 { "" } else { "s" }
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        serde_json::json!({
            "columns": [{"name": "host", "data_type": "Utf8"}, {"name": "v", "data_type": "Float64"}],
            "rows": [{"host": "a,b", "v": 1.5}, {"host": "c", "v": null}],
            "truncated": true,
            "elapsed_ms": 3
        })
    }

    #[test]
    fn csv_output_quotes_and_blanks_nulls() {
        assert_eq!(
            render(&sample(), OutputFormat::Csv),
            "host,v\n\"a,b\",1.5\nc,\n"
        );
    }

    #[test]
    fn table_output_aligns_and_notes_truncation() {
        let t = render(&sample(), OutputFormat::Table);
        let lines: Vec<_> = t.lines().collect();
        assert_eq!(lines[0], "host  v");
        assert_eq!(lines[1], "----  ---");
        assert_eq!(lines[2], "a,b   1.5");
        assert_eq!(lines[3], "c");
        assert!(lines[4].contains("2 rows") && lines[4].contains("more rows"));
    }
}
