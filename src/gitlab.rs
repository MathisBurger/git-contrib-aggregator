use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, de::DeserializeOwned};

use chrono::{Duration, Utc};
use crate::{
    config::GitlabPat,
    data_model::{ContributionsResponse, SourceTypeTotals},
};

#[derive(Deserialize)]
struct User {
    id: u64,
    username: String,
}

#[derive(Deserialize)]
struct PushData {
    commit_count: u32,
}

#[derive(Deserialize)]
struct Event {
    action_name: String,
    target_type: Option<String>,
    created_at: String,
    push_data: Option<PushData>,
}

/// Sends a request to GitLab and parses the JSON body. On failure, logs the
/// URL, HTTP status and raw response body so the cause is visible.
async fn send_and_parse<T: DeserializeOwned>(request: RequestBuilder, what: &str) -> T {
    let resp = request
        .send()
        .await
        .unwrap_or_else(|e| panic!("Cannot send {what} request to GitLab: {e}"));

    let status = resp.status();
    let url = resp.url().clone();
    let body = resp
        .text()
        .await
        .unwrap_or_else(|e| panic!("Cannot read {what} response body from GitLab ({url}): {e}"));

    match serde_json::from_str::<T>(&body) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("GitLab {what} request failed to parse");
            eprintln!("  URL:    {url}");
            eprintln!("  Status: {status}");
            eprintln!("  Error:  {e}");
            eprintln!("  Body:   {body}");
            panic!("Cannot parse {what} response from GitLab (status {status}): {e}");
        }
    }
}

/// Helper function to fetch paginated events from GitLab
async fn fetch_paginated_events(
    client: &Client,
    url: String,
    query: &[(&str, String)],
    token: &str,
) -> Vec<Event> {
    let mut results = Vec::new();
    let mut page = 1;

    loop {
        let request = client
            .get(&url)
            .query(query)
            .query(&[("page", page)])
            .header("PRIVATE-TOKEN", token);
        let resp: Vec<Event> = send_and_parse(request, "events").await;

        if resp.is_empty() {
            break;
        }

        results.extend(resp);
        page += 1;
    }

    results
}

pub async fn fetch_gitlab_contributions(pat: &GitlabPat, response: &mut ContributionsResponse) {
    let client = Client::new();
    // GitLab's events API only accepts dates (YYYY-MM-DD) for `after`/`before`,
    // and both bounds are exclusive.
    let today = Utc::now().date_naive();
    let from = (today - Duration::days(366)).format("%Y-%m-%d").to_string();
    let to = (today + Duration::days(1)).format("%Y-%m-%d").to_string();

    let request = client
        .get(format!("{}/user", pat.uri))
        .header("PRIVATE-TOKEN", &pat.token);
    let user: User = send_and_parse(request, "user").await;

    println!("Fetching contributions for user: {}", user.username);

    let url = format!("{}/users/{}/events", pat.uri, user.id);
    let query = [
        ("after", from),
        ("before", to),
        ("per_page", "100".to_string()),
    ];
    let events = fetch_paginated_events(&client, url, &query, &pat.token).await;

    let mut total_commits = 0;
    let mut total_issues = 0;
    let mut total_mrs = 0;

    for e in events {
        let date = &e.created_at[..10]; // YYYY-MM-DD
        let mut count = 0;

        match (e.action_name.as_str(), e.target_type.as_deref()) {
            ("pushed to", _) | ("pushed new", _) => {
                // Count real commits
                if let Some(push_data) = e.push_data {
                    count = push_data.commit_count;
                    total_commits += count;
                }
            }
            ("opened", Some("Issue")) | ("opened", Some("WorkItem")) => {
                count = 1;
                total_issues += 1;
            }
            ("opened", Some("MergeRequest")) => {
                count = 1;
                total_mrs += 1;
            }
            _ => {}
        }

        if count > 0 {
            response
                .by_date
                .entry(date.to_string())
                .or_default()
                .entry(pat.name.clone())
                .and_modify(|v| *v += count)
                .or_insert(count);
        }
    }

    response.by_source_total.insert(
        pat.name.clone(),
        SourceTypeTotals {
            commits: total_commits,
            issues: total_issues,
            merge_requests: total_mrs,
        },
    );
}
