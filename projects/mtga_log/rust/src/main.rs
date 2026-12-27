// A line-by-line port of projects/mtga_log (AIPL) for timing: the same data structures, the same
// algorithms, and std / serde_json in place of the AIPL builtins.
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::time::Instant;

// ---- hands.aipl ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Outcome {
    Won,
    Lost,
    Drew,
}

#[derive(Clone)]
struct Opening {
    game: u64,
    cards: Vec<u64>,
}

struct Dealing {
    game: u64,
    hand: Vec<u64>,
    cards: HashMap<u64, u64>,
}

struct Followed {
    dealing: Option<Dealing>,
    opening: Option<Opening>,
}

struct State {
    #[allow(dead_code)]
    seat: u64,
    started: Option<u64>,
    named: Vec<(u64, u64)>,
    hand: Option<Vec<u64>>,
    turn: Option<u64>,
}

const GAME_START: &str = "\"stage\": \"GameStage_Start\"";

fn followed(line: &str, dealing: Option<Dealing>) -> Followed {
    if dealing.is_none() && !line.contains(GAME_START) {
        return Followed {
            dealing,
            opening: None,
        };
    }
    let Ok(json) = serde_json::from_str::<Value>(line) else {
        return Followed {
            dealing,
            opening: None,
        };
    };
    let mut result = Followed {
        dealing,
        opening: None,
    };
    let states: Vec<State> = state_messages(&json)
        .map(|messages| messages.iter().filter_map(state).collect())
        .unwrap_or_default();
    for state in states {
        result = advanced(state, result);
    }
    result
}

fn state_messages(json: &Value) -> Option<&Vec<Value>> {
    json.get("greToClientEvent")?
        .get("greToClientMessages")?
        .as_array()
}

fn state(message: &Value) -> Option<State> {
    let state = message.get("gameStateMessage")?;
    let seat = message
        .get("systemSeatIds")?
        .as_array()?
        .first()?
        .as_u64()?;
    Some(State {
        seat,
        started: starts_game(state),
        named: objects(state)
            .map(|objects| objects.iter().filter_map(card).collect())
            .unwrap_or_default(),
        hand: hand_zone(state, seat),
        turn: turn_number(state),
    })
}

fn objects(state: &Value) -> Option<&Vec<Value>> {
    state.get("gameObjects")?.as_array()
}

fn turn_number(state: &Value) -> Option<u64> {
    state.get("turnInfo")?.get("turnNumber")?.as_u64()
}

fn starts_game(state: &Value) -> Option<u64> {
    if state.get("type")?.as_str() != Some("GameStateType_Full") {
        return None;
    }
    let info = state.get("gameInfo")?;
    if info.get("stage")?.as_str() != Some("GameStage_Start") {
        return None;
    }
    info.get("gameNumber")?.as_u64()
}

fn card(object: &Value) -> Option<(u64, u64)> {
    if object.get("type")?.as_str() != Some("GameObjectType_Card") {
        return None;
    }
    Some((
        object.get("instanceId")?.as_u64()?,
        object.get("grpId")?.as_u64()?,
    ))
}

fn hand_zone(state: &Value, seat: u64) -> Option<Vec<u64>> {
    let zone = state
        .get("zones")?
        .as_array()?
        .iter()
        .find(|zone| hand_owner(zone) == Some(seat))?;
    Some(
        zone.get("objectInstanceIds")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default(),
    )
}

fn hand_owner(zone: &Value) -> Option<u64> {
    if zone.get("type")?.as_str() != Some("ZoneType_Hand") {
        return None;
    }
    zone.get("ownerSeatId")?.as_u64()
}

fn advanced(state: State, followed: Followed) -> Followed {
    let State {
        started,
        named,
        hand,
        turn,
        ..
    } = state;
    let Followed {
        dealing,
        opening: settled,
    } = followed;
    let current = if let Some(game) = started {
        Some(Dealing {
            game,
            hand: vec![],
            cards: HashMap::new(),
        })
    } else {
        dealing
    };
    let Some(Dealing {
        game,
        hand: held,
        cards,
    }) = current
    else {
        return Followed {
            dealing: None,
            opening: settled,
        };
    };
    let mut known = cards;
    for (instance, card) in named {
        known.insert(instance, card);
    }
    let kept = hand.unwrap_or(held);
    if turn == Some(1) {
        return Followed {
            dealing: None,
            opening: Some(Opening {
                game,
                cards: kept
                    .iter()
                    .filter_map(|instance| known.get(instance))
                    .copied()
                    .collect(),
            }),
        };
    }
    Followed {
        dealing: Some(Dealing {
            game,
            hand: kept,
            cards: known,
        }),
        opening: settled,
    }
}

// ---- matches.aipl ----

#[derive(Clone)]
struct Match {
    id: String,
    time: String,
    opponent: Option<String>,
    games: Vec<Outcome>,
    result: Option<Outcome>,
    openings: Vec<Opening>,
}

struct Header {
    time: String,
    viewer: String,
}

struct Placed {
    id: String,
    opening: Opening,
}

struct Player {
    user_id: String,
    name: String,
    team: u64,
}

struct Finished {
    games: Vec<Outcome>,
    result: Outcome,
}

const ROOM_EVENT: &str = "MatchGameRoomStateChangedEvent";
const GAME_EVENT: &str = "GreToClientEvent";
const HEADER_START: &str = "[UnityCrossThreadLogger]";
const TO_VIEWER: &str = "Match to ";

fn played_matches(text: &str) -> Vec<Match> {
    let mut entries: Vec<Match> = vec![];
    let mut placed: Vec<Placed> = vec![];
    let mut dealing: Option<Dealing> = None;
    let mut current = String::new();
    let lines: Vec<&str> = text.split('\n').collect();
    for window in lines.windows(2) {
        let (line, next) = (window[0], window[1]);
        if let Some(header) = event_header(line, ROOM_EVENT) {
            if let Some(entry) = entry(next, header) {
                current = entry.id.clone();
                entries.push(entry);
            }
        } else if event_header(line, GAME_EVENT).is_some() {
            let Followed {
                dealing: following,
                opening,
            } = followed(next, dealing.take());
            dealing = following;
            if let Some(opening) = opening {
                placed.push(Placed {
                    id: current.clone(),
                    opening,
                });
            }
        }
    }
    let ids: Vec<String> = entries.iter().map(|entry| entry.id.clone()).collect();
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .filter_map(|id| {
            merged(
                entries.iter().filter(|entry| entry.id == id).collect(),
                placed
                    .iter()
                    .filter(|hand| hand.id == id)
                    .map(|hand| hand.opening.clone())
                    .collect(),
            )
        })
        .collect()
}

fn event_header(line: &str, event: &str) -> Option<Header> {
    let parts: Vec<&str> = line.split(": ").collect();
    if parts.len() != 3
        || parts[2] != event
        || !parts[0].starts_with(HEADER_START)
        || !parts[1].starts_with(TO_VIEWER)
    {
        return None;
    }
    Some(Header {
        time: parts[0][HEADER_START.len()..].to_string(),
        viewer: parts[1][TO_VIEWER.len()..].to_string(),
    })
}

fn entry(line: &str, Header { time, viewer }: Header) -> Option<Match> {
    let Ok(json) = serde_json::from_str::<Value>(line) else {
        return None;
    };
    let room = json
        .get("matchGameRoomStateChangedEvent")?
        .get("gameRoomInfo")?;
    let config = room.get("gameRoomConfig")?;
    let players: Vec<Player> = config
        .get("reservedPlayers")?
        .as_array()?
        .iter()
        .filter_map(player)
        .collect();
    let finished = finished(room, players.iter().find(|player| player.user_id == viewer));
    Some(Match {
        id: config.get("matchId")?.as_str()?.to_string(),
        time,
        opponent: players
            .iter()
            .find(|player| player.user_id != viewer)
            .map(|player| player.name.clone()),
        games: finished
            .as_ref()
            .map(|finished| finished.games.clone())
            .unwrap_or_default(),
        result: finished.map(|finished| finished.result),
        openings: vec![],
    })
}

fn player(json: &Value) -> Option<Player> {
    Some(Player {
        user_id: json.get("userId")?.as_str()?.to_string(),
        name: json.get("playerName")?.as_str()?.to_string(),
        team: json.get("teamId")?.as_u64()?,
    })
}

fn finished(room: &Value, viewer: Option<&Player>) -> Option<Finished> {
    let team = viewer?.team;
    let results = room
        .get("finalMatchResult")?
        .get("resultList")?
        .as_array()?;
    let whole = results
        .iter()
        .find(|result| scope(result) == Some("MatchScope_Match"))?;
    Some(Finished {
        games: results
            .iter()
            .filter(|result| scope(result) == Some("MatchScope_Game"))
            .map(|result| outcome(result, team))
            .collect(),
        result: outcome(whole, team),
    })
}

fn outcome(json: &Value, team: u64) -> Outcome {
    winner(json)
        .map(|winner| {
            if winner == team {
                Outcome::Won
            } else {
                Outcome::Lost
            }
        })
        .unwrap_or(Outcome::Drew)
}

fn scope(json: &Value) -> Option<&str> {
    json.get("scope")?.as_str()
}

fn winner(json: &Value) -> Option<u64> {
    json.get("winningTeamId")?.as_u64()
}

fn merged(entries: Vec<&Match>, openings: Vec<Opening>) -> Option<Match> {
    let first = entries.first()?;
    Some(Match {
        opponent: entries
            .iter()
            .filter_map(|entry| entry.opponent.clone())
            .next(),
        games: entries
            .iter()
            .map(|entry| &entry.games)
            .find(|games| !games.is_empty())
            .cloned()
            .unwrap_or_default(),
        result: entries.iter().filter_map(|entry| entry.result).next(),
        openings,
        ..(*first).clone()
    })
}

// ---- cards.aipl ----

const QUERY: &str = "
    select c.GrpId as id,
        (select l.Loc from Localizations_enUS l where l.LocId = c.TitleId
            order by case l.Formatted when 0 then 0 when 1 then 1 else 2 end limit 1) as name
    from Cards c
    where name is not null
";

fn list_files(directory: &str) -> std::io::Result<Vec<String>> {
    let mut files = vec![];
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        let text = path.to_str().unwrap().to_string();
        if path.is_dir() {
            files.extend(list_files(&text)?);
        } else {
            files.push(text);
        }
    }
    Ok(files)
}

fn is_card_database(path: &str) -> bool {
    path.contains("/Raw_CardDatabase_") && path.ends_with(".mtga")
}

fn newest_card_database(directories: &[String]) -> Result<String, String> {
    let mut databases: Vec<String> = vec![];
    for directory in directories {
        if let Ok(files) = list_files(directory) {
            databases.extend(files.into_iter().filter(|file| is_card_database(file)));
        }
    }
    if databases.is_empty() {
        return Err(format!("no card database in {}", directories.join(", ")));
    }
    if databases.len() == 1 {
        return Ok(databases[0].clone());
    }
    let mut newest = String::new();
    let mut newest_time: i64 = -1;
    for database in &databases {
        let seconds = std::fs::metadata(database)
            .and_then(|metadata| metadata.modified())
            .map_err(|e| e.to_string())?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs() as i64;
        if seconds > newest_time {
            newest = database.clone();
            newest_time = seconds;
        }
    }
    Ok(newest)
}

fn names_from_rows(text: &str) -> Result<HashMap<u64, String>, String> {
    let json: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let rows = json
        .as_array()
        .ok_or("the card database's rows are not a list")?;
    let entries: Vec<(u64, String)> = rows
        .iter()
        .map(card_entry)
        .collect::<Option<Vec<_>>>()
        .ok_or("a card has no id or no name")?;
    Ok(entries.into_iter().collect())
}

fn card_entry(row: &Value) -> Option<(u64, String)> {
    Some((
        row.get("id")?.as_u64()?,
        row.get("name")?.as_str()?.to_string(),
    ))
}

// ---- main.aipl ----

fn tabulate(rows: Vec<Vec<String>>, headers: &[&str]) -> String {
    let mut widths: Vec<usize> = headers
        .iter()
        .map(|header| header.chars().count())
        .collect();
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let rule = |fill: &str| {
        format!(
            "+{}+",
            widths
                .iter()
                .map(|width| fill.repeat(width + 2))
                .collect::<Vec<_>>()
                .join("+")
        )
    };
    let cells_line = |cells: Vec<&str>| {
        format!(
            "|{}|",
            cells
                .iter()
                .zip(&widths)
                .map(|(text, width)| format!(" {:<width$} ", text, width = *width))
                .collect::<Vec<_>>()
                .join("|")
        )
    };
    let mut lines = vec![rule("-"), cells_line(headers.to_vec()), rule("=")];
    for row in &rows {
        lines.push(cells_line(row.iter().map(String::as_str).collect()));
    }
    lines.push(rule("-"));
    lines.join("\n")
}

fn letter(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Won => "W",
        Outcome::Lost => "L",
        Outcome::Drew => "D",
    }
}

fn shown(outcome: Option<Outcome>) -> &'static str {
    match outcome {
        Some(Outcome::Won) => "Won",
        Some(Outcome::Lost) => "Lost",
        Some(Outcome::Drew) => "Drew",
        None => "",
    }
}

fn row(m: &Match) -> Vec<String> {
    vec![
        m.time.clone(),
        m.opponent.clone().unwrap_or_default(),
        m.openings
            .iter()
            .map(|opening| opening.cards.len().to_string())
            .collect::<Vec<_>>()
            .join(" "),
        m.games
            .iter()
            .map(|game| letter(*game))
            .collect::<Vec<_>>()
            .join(""),
        shown(m.result).to_string(),
        m.id.clone(),
    ]
}

fn opening_hands(matches: &[Match], names: &HashMap<u64, String>) -> String {
    matches
        .iter()
        .map(
            |Match {
                 time,
                 opponent,
                 openings,
                 ..
             }| {
                let mut lines = vec![format!(
                    "{} vs {}",
                    time,
                    opponent.clone().unwrap_or("?".to_string())
                )];
                lines.extend(openings.iter().map(|Opening { game, cards }| {
                    let mut named: Vec<String> = cards
                        .iter()
                        .map(|card| names.get(card).cloned().unwrap_or(format!("#{}", card)))
                        .collect();
                    named.sort();
                    format!("  Game {}: {}", game, named.join(", "))
                }));
                lines.join("\n")
            },
        )
        .collect::<Vec<_>>()
        .join("\n")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = std::env::var("HOME").unwrap_or_default();
    let path = args.first().cloned().unwrap_or(format!(
        "{}/Library/Logs/Wizards Of The Coast/MTGA/Player.log",
        home
    ));
    let mut timings: Vec<(&str, u128)> = vec![];
    let clock = Instant::now();
    let lap = |name: &'static str, timings: &mut Vec<(&str, u128)>| {
        timings.push((name, clock.elapsed().as_nanos()));
    };

    let text = std::fs::read_to_string(&path).unwrap();
    lap("read", &mut timings);
    let played = played_matches(&text);
    lap("matches", &mut timings);

    let directories = vec![
        format!(
            "{}/Library/Application Support/com.wizards.mtga/Downloads/Raw",
            home
        ),
        format!(
            "{}/Library/Application Support/Steam/steamapps/common/MTGA/MTGA_Data/Downloads/Raw",
            home
        ),
    ];
    let database = newest_card_database(&directories).unwrap();
    lap("find_database", &mut timings);
    let output = Command::new("sqlite3")
        .args(["-readonly", "-json", &database, QUERY])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    lap("sqlite3", &mut timings);
    let names = names_from_rows(&stdout).unwrap();
    lap("names", &mut timings);

    println!(
        "{}",
        tabulate(
            played.iter().map(row).collect(),
            &["Started", "Opponent", "Hands", "Games", "Result", "Match id"]
        )
    );
    let hands = opening_hands(&played, &names);
    if !hands.is_empty() {
        println!("\n{}", hands);
    }
    lap("render", &mut timings);
    let mut previous = 0;
    for (name, at) in timings {
        println!("TIMING {} {}", name, at - previous);
        previous = at;
    }
}
