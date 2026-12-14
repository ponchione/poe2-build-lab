use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};

use crate::character::store::{
    list_characters_report, show_character_profile, update_character_loaded,
};
use crate::character::{
    CharacterListReport, CharacterProfile, CharacterShowReport, CharacterUseReport,
    CreateCharacterOptions, UpdateCharacterOptions, archive_character, create_character,
    resolve_character_slug, set_active_character, show_character, update_character,
};
use crate::config::WorkspacePaths;

#[derive(Debug, Args)]
pub struct CharArgs {
    #[command(subcommand)]
    pub command: CharSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum CharSubcommand {
    /// Create a new character workspace under builds/<slug>/
    New(CharNewArgs),
    /// List character workspaces under builds/
    List(CharListArgs),
    /// Set the active character in builds/.active
    Use(CharUseArgs),
    /// Show details for a character workspace (defaults to active character)
    Show(CharShowArgs),
    /// Update character metadata in character.toml
    Update(CharUpdateArgs),
    /// Archive (or unarchive) a character workspace
    Archive(CharArchiveArgs),
}

#[derive(Debug, Args)]
pub struct CharNewArgs {
    /// Filename-safe slug ([a-z0-9_-]+)
    pub slug: String,

    /// Playable PoE 2 v1.0 class (required unless --from is provided)
    #[arg(long)]
    pub class: Option<String>,

    /// Optional ascendancy name or internal ID (e.g. Assassin or Shadow1)
    #[arg(long)]
    pub ascendancy: Option<String>,

    /// Human-readable character display name
    #[arg(long, alias = "name")]
    pub display_name: Option<String>,

    /// League name (defaults to "Conquerors of Wraeclast")
    #[arg(long)]
    pub league: Option<String>,

    /// Current character level (1..=100; defaults to 1 or imported spec level)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
    pub level: Option<u8>,

    /// Current milestone checkpoint (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Default guardrail profile (balanced, relaxed, active)
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

    /// Optional BuildSpec (.toml/.json), PoB2 .xml, or share code to import as spec.toml
    #[arg(long)]
    pub from: Option<String>,

    /// Tag(s) for organizing characters (repeatable)
    #[arg(long = "tag")]
    pub tags: Vec<String>,

    /// Optional notes saved in character.toml
    #[arg(long)]
    pub notes: Option<String>,

    /// Set this new character as active immediately (auto-activates if none is active)
    #[arg(long)]
    pub activate: bool,
}

#[derive(Debug, Args)]
pub struct CharListArgs {
    /// Include archived characters
    #[arg(long)]
    pub include_archived: bool,
}

#[derive(Debug, Args)]
pub struct CharUseArgs {
    /// Character slug to activate
    pub slug: String,
}

#[derive(Debug, Args)]
pub struct CharShowArgs {
    /// Character slug to inspect (defaults to active character)
    pub slug: Option<String>,
}

#[derive(Debug, Args)]
pub struct CharUpdateArgs {
    /// Character slug to update (defaults to active character)
    pub slug: Option<String>,

    /// New display name
    #[arg(long, alias = "name")]
    pub display_name: Option<String>,

    /// Set PoE 2 in-game character name (used for Client.txt companion event matching)
    #[arg(long, alias = "ign", conflicts_with = "clear_in_game_name")]
    pub in_game_name: Option<String>,

    /// Clear PoE 2 in-game character name
    #[arg(long, conflicts_with = "in_game_name")]
    pub clear_in_game_name: bool,

    /// Set ascendancy (display name or internal ID)
    #[arg(long, conflicts_with = "clear_ascendancy")]
    pub ascendancy: Option<String>,

    /// Clear ascendancy
    #[arg(long, conflicts_with = "ascendancy")]
    pub clear_ascendancy: bool,

    /// Update league
    #[arg(long)]
    pub league: Option<String>,

    /// Update current level (1..=100)
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
    pub level: Option<u8>,

    /// Update current milestone (act1..act6, early-maps, endgame)
    #[arg(long)]
    pub milestone: Option<String>,

    /// Update default guardrail profile (balanced, relaxed, active)
    #[arg(long, value_parser = ["balanced", "relaxed", "active"])]
    pub profile: Option<String>,

    /// Update active_spec filename inside builds/<slug>/ (e.g. spec.toml or live.toml)
    #[arg(long)]
    pub active_spec: Option<String>,

    /// Replace tags (repeatable)
    #[arg(long = "tag", conflicts_with = "clear_tags")]
    pub tags: Vec<String>,

    /// Clear all tags
    #[arg(long, conflicts_with = "tags")]
    pub clear_tags: bool,

    /// Set notes
    #[arg(long, conflicts_with = "clear_notes")]
    pub notes: Option<String>,

    /// Clear notes
    #[arg(long, conflicts_with = "notes")]
    pub clear_notes: bool,
}

#[derive(Debug, Args)]
pub struct CharArchiveArgs {
    /// Character slug to archive or unarchive
    pub slug: String,

    /// Unarchive an archived character
    #[arg(long)]
    pub unarchive: bool,
}

pub fn run(paths: &WorkspacePaths, args: CharArgs, json_output: bool) -> Result<ExitCode> {
    match args.command {
        CharSubcommand::New(new_args) => {
            let profile = create_character(
                paths,
                CreateCharacterOptions {
                    slug: new_args.slug,
                    display_name: new_args.display_name,
                    class: new_args.class,
                    ascendancy: new_args.ascendancy,
                    league: new_args.league,
                    current_level: new_args.level,
                    current_milestone: new_args.milestone,
                    guardrail_profile: new_args.profile,
                    from: new_args.from,
                    tags: new_args.tags,
                    notes: new_args.notes,
                    activate: new_args.activate,
                },
            )?;
            let show = show_character_profile(paths, profile)?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&show)?);
            } else {
                print_show_pretty(&show, "created");
            }
        }
        CharSubcommand::List(list_args) => {
            let report = list_characters_report(paths, list_args.include_archived)?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_list_pretty(&report);
            }
        }
        CharSubcommand::Use(use_args) => {
            let profile = set_active_character(paths, &use_args.slug)?;
            let report = CharacterUseReport {
                active_slug: profile.slug.clone(),
                character: profile,
            };
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_profile_line("active character set:", &report.character, true);
            }
        }
        CharSubcommand::Show(show_args) => {
            let report = show_character(paths, show_args.slug.as_deref())?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_show_pretty(&report, "show");
            }
        }
        CharSubcommand::Update(upd_args) => {
            let in_game_name = if upd_args.clear_in_game_name {
                Some(None)
            } else {
                upd_args.in_game_name.map(Some)
            };
            let ascendancy = if upd_args.clear_ascendancy {
                Some(None)
            } else {
                upd_args.ascendancy.map(Some)
            };
            let tags = if upd_args.clear_tags {
                Some(Vec::new())
            } else if upd_args.tags.is_empty() {
                None
            } else {
                Some(upd_args.tags)
            };
            let notes = if upd_args.clear_notes {
                Some(None)
            } else {
                upd_args.notes.map(Some)
            };
            let opts = UpdateCharacterOptions {
                display_name: upd_args.display_name,
                in_game_name,
                ascendancy,
                league: upd_args.league,
                current_level: upd_args.level,
                current_milestone: upd_args.milestone,
                guardrail_profile: upd_args.profile,
                active_spec: upd_args.active_spec,
                tags,
                notes,
            };
            let profile = match upd_args.slug {
                Some(s) => update_character(paths, &s, opts)?,
                None => {
                    let (_, _, loaded) = resolve_character_slug(paths, None)?;
                    update_character_loaded(paths, loaded, opts)?
                }
            };
            let report = show_character_profile(paths, profile)?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_show_pretty(&report, "updated");
            }
        }
        CharSubcommand::Archive(arch_args) => {
            let profile = archive_character(paths, &arch_args.slug, !arch_args.unarchive)?;
            let report = show_character_profile(paths, profile)?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let verb = if arch_args.unarchive {
                    "unarchived"
                } else {
                    "archived"
                };
                print_show_pretty(&report, verb);
            }
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn print_profile_line(prefix: &str, c: &CharacterProfile, active: bool) {
    let star = if active { "*" } else { " " };
    let asc = c.ascendancy.as_deref().unwrap_or("Unascended");
    println!(
        "{prefix} {star} {} ({}) — Lv {} {} / {} [milestone={}, profile={}, spec={}]",
        c.slug,
        c.display_name,
        c.current_level,
        c.class,
        asc,
        c.current_milestone,
        c.guardrail_profile,
        c.active_spec
    );
}

fn print_list_pretty(r: &CharacterListReport) {
    if r.characters.is_empty() {
        println!(
            "poe2lab char list: no characters found (run 'poe2lab char new <slug> --class <Class>')"
        );
        return;
    }
    println!(
        "poe2lab char list: {} character(s) (active={})",
        r.characters.len(),
        r.active_slug.as_deref().unwrap_or("none")
    );
    for c in &r.characters {
        let marker = if c.active { "*" } else { " " };
        let asc = c.ascendancy.as_deref().unwrap_or("Unascended");
        let archived_tag = if c.archived { " [ARCHIVED]" } else { "" };
        println!(
            "  {marker} {:<20} Lv {:<3} {:<10} ({})  ms={:<10} prof={:<8} spec={:<9} snaps={} deaths={} loot={}{}",
            c.slug,
            c.current_level,
            c.class,
            asc,
            c.current_milestone,
            c.guardrail_profile,
            c.active_spec,
            c.snapshot_count,
            c.death_count,
            c.loot_eval_count,
            archived_tag
        );
    }
}

fn print_show_pretty(r: &CharacterShowReport, action: &str) {
    let c = &r.character;
    let asc = c.ascendancy.as_deref().unwrap_or("Unascended");
    println!(
        "poe2lab char {action}: {} ({}){}",
        c.slug,
        c.display_name,
        if r.active { " [ACTIVE]" } else { "" }
    );
    println!(
        "  identity:   Lv {} {} / {} (league={}{})",
        c.current_level,
        c.class,
        asc,
        c.league,
        c.in_game_name
            .as_deref()
            .map_or(String::new(), |ign| format!(", ign={ign}"))
    );
    println!(
        "  defaults:   milestone={} profile={} active_spec={}",
        c.current_milestone, c.guardrail_profile, c.active_spec
    );
    println!("  dir:        {}", r.character_dir);
    println!("  spec:       {}", r.spec_path);
    if let Some(live) = &r.live_spec_path {
        println!("  live:       {live}");
    }
    println!(
        "  history:    snapshots={} deaths={} loot_evals={} archived={}",
        r.snapshot_count, r.death_count, r.loot_eval_count, c.archived
    );
    if !c.tags.is_empty() {
        println!("  tags:       {}", c.tags.join(", "));
    }
    if let Some(notes) = &c.notes {
        println!("  notes:      {notes}");
    }
}
