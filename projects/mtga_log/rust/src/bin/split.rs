use serde_json::Value;
use std::collections::HashMap;
use std::process::Command;
use std::time::Instant;

const QUERY: &str = "
    select c.GrpId as id,
        (select l.Loc from Localizations_enUS l where l.LocId = c.TitleId
            order by case l.Formatted when 0 then 0 when 1 then 1 else 2 end limit 1) as name
    from Cards c
    where name is not null
";

fn main() {
    let home = std::env::var("HOME").unwrap();
    let dir = format!(
        "{home}/Library/Application Support/Steam/steamapps/common/MTGA/MTGA_Data/Downloads/Raw"
    );
    let database = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path().to_str().unwrap().to_string())
        .find(|p| p.contains("/Raw_CardDatabase_"))
        .unwrap();
    let out = Command::new("sqlite3")
        .args(["-readonly", "-json", &database, QUERY])
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let start = Instant::now();
    let json: Value = serde_json::from_str(&stdout).unwrap();
    let parsed_at = start.elapsed().as_nanos();
    let rows = json.as_array().unwrap();
    let entries: Vec<(u64, String)> = rows
        .iter()
        .map(|row| {
            Some((
                row.get("id")?.as_u64()?,
                row.get("name")?.as_str()?.to_string(),
            ))
        })
        .collect::<Option<Vec<_>>>()
        .unwrap();
    let entries_at = start.elapsed().as_nanos();
    let names: HashMap<u64, String> = entries.into_iter().collect();
    let dict_at = start.elapsed().as_nanos();
    println!("TIMING parse {}", parsed_at);
    println!("TIMING entries {}", entries_at - parsed_at);
    println!("TIMING to_dict {}", dict_at - entries_at);
    println!(
        "BYTES {} rows {} names {}",
        stdout.len(),
        rows.len(),
        names.len()
    );
}
