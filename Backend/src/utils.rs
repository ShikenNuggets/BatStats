use std::collections::{HashMap, HashSet};

use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};

use crate::speedrun_api::{
    src_api,
    types::{
        leaderboard::Leaderboard,
        run::{RunPlayer, RunPlayerType},
    },
};

pub async fn get_player_name(player: &RunPlayer) -> Option<String> {
    if let RunPlayerType::Guest = player.rel {
        return player.name.clone();
    }

    if player.id.is_none() {
        return player.name.clone();
    }

    let user = src_api::get_user(&player.id.clone().unwrap()).await;
    user.as_ref()?;

    Some(user.unwrap().names.international)
}

async fn get_all_runners(leaderboards: &Vec<Leaderboard>) -> HashSet<String> {
    let mut runners: HashSet<String> = HashSet::new();

    for leaderboard in leaderboards {
        for run in &leaderboard.runs {
            let Some(player) = run.run.players.first() else {
                continue;
            };
            let Some(player_name) = get_player_name(player).await else {
                continue;
            };
            runners.insert(player_name);
        }
    }

    runners
}

pub fn get_fastest_time(leaderboard: &Leaderboard) -> Option<f64> {
    if leaderboard.runs.is_empty() {
        return None;
    }

    Some(leaderboard.runs.first().unwrap().run.times.primary_t)
}

fn get_slowest_time(leaderboard: &Leaderboard) -> Option<f64> {
    if leaderboard.runs.is_empty() {
        return None;
    }

    Some(leaderboard.runs.last().unwrap().run.times.primary_t)
}

pub fn get_average_time(leaderboard: &Leaderboard) -> Option<f64> {
    if leaderboard.runs.is_empty() {
        return None;
    }

    let mut total_time: f64 = 0.0;
    for run in &leaderboard.runs {
        total_time += run.run.times.primary_t;
    }

    Some(total_time / (leaderboard.runs.len() as f64))
}

fn is_more_than_n_years_ago(date: &Date, years: i64) -> bool {
    let current_date = Timestamp::now().to_zoned_datetime(TimeZone::UTC).date();
    let n_years_ago = current_date.checked_sub((365 * years).days()).unwrap();
    date < &n_years_ago
}

pub fn get_adjusted_average_time(leaderboard: &Leaderboard) -> Option<f64> {
    let real_average = get_average_time(leaderboard);
    if real_average.is_none() || leaderboard.runs.len() < 5 {
        return real_average;
    }
    let real_average = real_average.unwrap();

    let mut total_time: f64 = 0.0;
    let mut num_times: i64 = 0;

    for run in &leaderboard.runs {
        if run.run.date.is_none() {
            continue; // Ignore runs that are too old to have a date
        }

        if run.run.times.primary_t > real_average
            && is_more_than_n_years_ago(&run.run.date.unwrap(), 5)
        {
            continue; // Ignore very old runs that are above average
        }

        num_times += 1;
        total_time += run.run.times.primary_t;
    }

    if num_times == 0 {
        return Some(real_average);
    }

    let adjusted_average = total_time / (num_times as f64);

    if !adjusted_average.is_finite() || adjusted_average <= 0.0 || adjusted_average > real_average {
        return Some(real_average);
    }

    Some(adjusted_average)
}

async fn get_runner_times_map(leaderboard: &Leaderboard) -> HashMap<String, f64> {
    let mut run_times: HashMap<String, f64> = HashMap::new();

    let fastest_time = get_fastest_time(leaderboard);
    let slowest_time = get_slowest_time(leaderboard);

    if fastest_time.is_none() || slowest_time.is_none() {
        return run_times;
    }

    for run in &leaderboard.runs {
        let Some(player) = run.run.players.first() else {
            continue;
        };
        let Some(runner_name) = get_player_name(player).await else {
            continue;
        };

        if !run_times.contains_key(&runner_name)
            || run_times[&runner_name] > run.run.times.primary_t
        {
            run_times.insert(runner_name, run.run.times.primary_t);
        }
    }

    run_times
}

/// Returns `true` when `leaderboard`'s category should be excluded from missing-run penalty
/// aggregates (`runner_times` and `runner_ranks`) because its category is marked `miscellaneous`
/// or cannot be resolved from speedrun.com.
///
/// World record counts (`get_world_records`, `get_oldest_world_records`) and Mastery calculations
/// intentionally retain miscellaneous categories.
pub async fn should_exclude_misc_category(leaderboard: &Leaderboard) -> bool {
    let Some(api_category) = src_api::get_category(&leaderboard.category).await else {
        return true;
    };
    api_category.miscellaneous
}

async fn get_total_runner_times(
    leaderboards: &Vec<Leaderboard>,
    subtract_from_wr: bool,
) -> HashMap<String, f64> {
    let mut runner_times: HashMap<String, f64> = HashMap::new();

    let all_runners = get_all_runners(leaderboards).await;
    for runner in &all_runners {
        runner_times.insert(runner.to_string(), 0.0);
    }

    for leaderboard in leaderboards {
        if should_exclude_misc_category(leaderboard).await {
            continue;
        }

        let fastest_time = get_fastest_time(leaderboard);
        let slowest_time = get_slowest_time(leaderboard);
        let times = get_runner_times_map(leaderboard).await;

        if fastest_time.is_none() || slowest_time.is_none() || times.is_empty() {
            println!(
                "Something went wrong for leaderboard of category {}",
                leaderboard.category
            );
            continue;
        }

        let fastest_time = fastest_time.unwrap();
        let slowest_time = slowest_time.unwrap();
        let missing_penalty = if subtract_from_wr {
            slowest_time - fastest_time
        } else {
            slowest_time
        };

        for runner in &all_runners {
            let time_to_add = match times.get(runner) {
                Some(&runner_time) if subtract_from_wr => runner_time - fastest_time,
                Some(&runner_time) => runner_time,
                None => missing_penalty,
            };

            *runner_times.entry(runner.clone()).or_insert(0.0) += time_to_add;
        }
    }

    runner_times
}

pub async fn get_leaderboard_for_subcategory(
    game_id: &str,
    category_id: &str,
    var_id: &str,
    val_id: &str,
) -> Option<Leaderboard> {
    let mut vars: HashMap<String, String> = HashMap::new();
    vars.insert(var_id.to_string(), val_id.to_string());
    return src_api::get_leaderboard(game_id, category_id, &vars).await;
}

pub async fn combine_times_best_only(leaderboards: &Vec<Leaderboard>) -> HashMap<String, f64> {
    let mut combined_times: HashMap<String, f64> = HashMap::new();

    for leaderboard in leaderboards {
        let lb_temp = vec![leaderboard.clone()];
        let times = get_total_runner_times(&lb_temp, false).await;
        for time in times {
            if !combined_times.contains_key(&time.0) || combined_times[&time.0] > time.1 {
                combined_times.insert(time.0, time.1);
            }
        }
    }

    combined_times
}

pub async fn get_game_name_from_leaderboard(leaderboard: &Leaderboard) -> String {
    let game = src_api::get_game(&leaderboard.game).await;
    if game.is_none() {
        return "Unknown Game".to_string();
    }

    let game_name = game.unwrap().names.international;
    if game_name.contains("Asylum") {
        return "Asylum".to_string();
    } else if game_name.contains("City") {
        return "City".to_string();
    } else if game_name.contains("Origins") {
        return "Origins".to_string();
    } else if game_name.contains("Knight") {
        return "Knight".to_string();
    }

    game_name
}

pub async fn get_category_name_from_leaderboard(leaderboard: &Leaderboard) -> String {
    let category = src_api::get_category(&leaderboard.category).await;
    if category.is_none() {
        return "Unknown Category".to_string();
    }

    category.unwrap().name
}

pub async fn get_subcategory_name_from_leaderboard(leaderboard: &Leaderboard) -> String {
    let mut subcategory_parts: Vec<String> = Vec::new();

    for (var_id, value_id) in &leaderboard.values {
        let var = src_api::get_variable(var_id).await;
        if var.is_none() {
            continue;
        }

        let var = var.unwrap();
        if !var.is_subcategory {
            continue;
        }

        if let Some(value) = var.values.values.get(value_id) {
            subcategory_parts.push(value.label.clone());
        }
    }

    if subcategory_parts.is_empty() {
        return "".to_string();
    }

    subcategory_parts.join(", ")
}

pub async fn get_full_category_name(leaderboard: &Leaderboard) -> String {
    let game_name = get_game_name_from_leaderboard(leaderboard).await;
    let category_name = get_category_name_from_leaderboard(leaderboard).await;
    let subcategory_name = get_subcategory_name_from_leaderboard(leaderboard).await;

    if subcategory_name.is_empty() {
        return format!("{} - {}", game_name, category_name);
    }

    format!("{} - {} ({})", game_name, category_name, subcategory_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_leaderboard(runs: Vec<(i32, f64, Vec<&str>)>) -> Leaderboard {
        let runs_json: Vec<serde_json::Value> = runs
            .into_iter()
            .enumerate()
            .map(|(idx, (place, time, players))| {
                let players_json: Vec<serde_json::Value> = players
                    .into_iter()
                    .map(|name| {
                        serde_json::json!({
                            "rel": "guest",
                            "id": null,
                            "name": name,
                            "uri": format!("https://example.com/guests/{name}")
                        })
                    })
                    .collect();

                serde_json::json!({
                    "place": place,
                    "run": {
                        "id": format!("run_{idx}"),
                        "weblink": format!("https://example.com/runs/run_{idx}"),
                        "game": "game1",
                        "level": null,
                        "category": "cat1",
                        "comment": null,
                        "status": {
                            "status": "verified",
                            "examiner": null,
                            "verify-date": null
                        },
                        "players": players_json,
                        "date": "2024-01-01",
                        "submitted": null,
                        "times": {
                            "primary": "PT100S",
                            "primary_t": time,
                            "realtime": null,
                            "realtime_t": null,
                            "realtime_noloads": null,
                            "realtime_noloads_t": null,
                            "ingame": null,
                            "ingame_t": null
                        },
                        "system": {
                            "platform": null,
                            "emulated": false,
                            "region": null
                        },
                        "splits": null,
                        "values": {}
                    }
                })
            })
            .collect();

        serde_json::from_value(serde_json::json!({
            "weblink": "https://example.com/lb",
            "game": "game1",
            "category": "cat1",
            "level": null,
            "platform": null,
            "region": null,
            "emulators": null,
            "video-only": false,
            "timing": "realtime",
            "values": {},
            "runs": runs_json,
            "links": []
        }))
        .expect("valid test leaderboard")
    }

    #[tokio::test]
    async fn test_empty_players_and_coop_attribution() {
        let lb = make_leaderboard(vec![
            (1, 100.0, vec![]),
            (2, 120.0, vec!["PrimaryRunner", "CoopPartner"]),
        ]);

        let runners = get_all_runners(&vec![lb.clone()]).await;
        assert_eq!(runners, HashSet::from(["PrimaryRunner".to_string()]));

        let times = get_runner_times_map(&lb).await;
        assert_eq!(times.get("PrimaryRunner"), Some(&120.0));
        assert!(!times.contains_key("CoopPartner"));
    }

    #[test]
    fn test_get_adjusted_average_time_all_dateless_runs() {
        let mut lb = make_leaderboard(vec![
            (1, 100.0, vec!["R1"]),
            (2, 120.0, vec!["R2"]),
            (3, 140.0, vec!["R3"]),
            (4, 160.0, vec!["R4"]),
            (5, 180.0, vec!["R5"]),
        ]);
        for run in &mut lb.runs {
            run.run.date = None;
        }

        let avg = get_adjusted_average_time(&lb);
        assert_eq!(avg, Some(140.0));
    }

    #[tokio::test]
    async fn test_get_total_runner_times_missing_runner_penalty() {
        let cat: crate::speedrun_api::types::category::Category =
            serde_json::from_value(serde_json::json!({
                "id": "cat1",
                "name": "Any%",
                "weblink": "https://example.com/cat1",
                "type": "per-game",
                "rules": "",
                "players": { "type": "exactly", "value": 1 },
                "miscellaneous": false,
                "links": []
            }))
            .expect("valid test category");
        crate::speedrun_api::src_cache::CATEGORY_CACHE.insert(&cat);

        let lb1 = make_leaderboard(vec![
            (1, 100.0, vec!["RunnerA"]),
            (2, 150.0, vec!["RunnerB"]),
        ]);
        let lb2 = make_leaderboard(vec![
            (1, 200.0, vec!["RunnerA"]),
            (2, 260.0, vec!["RunnerC"]),
        ]);
        let boards = vec![lb1, lb2];

        let raw_totals = get_total_runner_times(&boards, false).await;
        assert_eq!(raw_totals.get("RunnerA"), Some(&300.0));
        assert_eq!(raw_totals.get("RunnerB"), Some(&410.0));
        assert_eq!(raw_totals.get("RunnerC"), Some(&410.0));

        let delta_totals = get_total_runner_times(&boards, true).await;
        assert_eq!(delta_totals.get("RunnerA"), Some(&0.0));
        assert_eq!(delta_totals.get("RunnerB"), Some(&110.0));
        assert_eq!(delta_totals.get("RunnerC"), Some(&110.0));
    }
}
