//! What each tool is in the workstation window and on the command line, so a tool added to the
//! server has to say where a person reaches it. The MCP router is the one door that changes the
//! synth; the window and the command line are two ways through it.
//!
//! A tool that does one thing has one row. A tool with an `action` or a `kind` has a row for each
//! value of it, because a row for the whole tool would hide a new action with no control behind
//! the ones that have one. The values are read from the enum in the tool's own input schema
//! ([`parts_of`]), so a value added there needs a row here ([`row_faults`]). A choice under any
//! other name, such as `mode` or `direction`, is not split. An `action` or a `kind` deeper inside
//! the input is a fault unless [`NESTED_FIELDS`] says why it needs no row.
//!
//! The rows are checked against the server's own tool list and against the window's code by the
//! app's parity test (`crates/ps3300-app/tests/parity.rs`).

use std::collections::BTreeSet;

use rmcp::model::JsonObject;
use serde_json::Value;

/// How the workstation window reaches a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    /// A control of its own, named here as the window shows it, that calls the tool.
    Bespoke(&'static str),
    /// No control of its own: the window's command palette lists it, with a form built from its
    /// input schema.
    Palette,
    /// The window does not call it, for the reason given.
    Exempt(&'static str),
}

/// How the command line reaches a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    /// `call <tool>` with the tool's arguments.
    Call,
    /// `call <tool>`, and a short verb of its own as well.
    Alias(&'static str),
    /// The command line does not call it, for the reason given.
    Exempt(&'static str),
}

/// Which part of its tool a row is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// All of it: the tool has no `action` and no `kind`.
    Whole,
    /// One value of the tool's `action`.
    Action(&'static str),
    /// One value of the tool's `kind`. A tool with both has a row for each value of each.
    Kind(&'static str),
}

impl Part {
    /// The input field and the value this row stands for, or `None` for a whole tool.
    pub fn field_and_value(self) -> Option<(&'static str, &'static str)> {
        match self {
            Part::Whole => None,
            Part::Action(v) => Some(("action", v)),
            Part::Kind(v) => Some(("kind", v)),
        }
    }
}

/// One row: a tool, or one action or kind of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub tool: &'static str,
    pub part: Part,
    pub window: Window,
    pub cli: Cli,
}

const fn row(tool: &'static str, window: Window, cli: Cli) -> Capability {
    Capability { tool, part: Part::Whole, window, cli }
}

/// A row for one `action` of a tool that has several.
const fn act(tool: &'static str, action: &'static str, window: Window, cli: Cli) -> Capability {
    Capability { tool, part: Part::Action(action), window, cli }
}

use Cli::{Alias, Call};
use Window::{Bespoke, Palette};

/// Why the window does not call stop_trajectory_and_panic.
const PANIC_DIRECT: &str = "PANIC stops the engine itself, so nothing between the button and the synth can hold it up";
/// Why the window does not call audition_chord.
const HELD_KEY: &str = "a key held in the window is a gesture: note on at the press and note off at the release, not a chord of a set length";
/// Why the window does not take or give back the lease.
const WINDOW_ALWAYS_WINS: &str = "the window holds no lease: any window action takes control from an agent";
/// Why the command line does not take or give back the lease.
const ONE_CALL_SESSION: &str = "a lease lasts as long as its session, and each command line call is a session of its own";

/// Every tool, and every action of a tool that has them, in the order of the tool map in the
/// acoustic guide.
pub const MANIFEST: &[Capability] = &[
    // Look and change
    row("get_synth_status_and_patch", Palette, Alias("status")),
    row("apply_semantic_patch", Bespoke("panel macros: Init, Copy panel 1, Reset pitch"), Call),
    row("set_microtuning", Bespoke("temperament macro"), Call),
    row("set_note_swoop", Palette, Call),
    row("undo_or_redo", Bespoke("Undo and Redo"), Alias("undo")),
    row("keep", Bespoke("the Keep window"), Call),
    // Presets
    row("list_presets", Palette, Call),
    row("load_preset", Bespoke("preset picker"), Alias("load")),
    row("save_preset", Bespoke("Save preset"), Call),
    row("play_factory_gesture", Bespoke("Cluster to Chord"), Call),
    // Play
    row("audition_chord", Window::Exempt(HELD_KEY), Call),
    row("play_trajectory", Palette, Alias("play")),
    row("play_spectrum", Palette, Call),
    row("play_midi_file", Palette, Call),
    row("stop_trajectory_and_panic", Window::Exempt(PANIC_DIRECT), Alias("panic")),
    // Measure and record
    row("measure", Bespoke("Check the sound"), Call),
    row("compare_gesture", Palette, Call),
    row("capture_last", Bespoke("Keep last minute, Keep 60 s in the toolbar"), Call),
    row("capture_voice", Palette, Call),
    row("explore_modulation", Palette, Call),
    row("render_take", Palette, Call),
    row("listen", Palette, Call),
    // Voice
    row("voice_to_patch", Palette, Call),
    row("voice_to_trajectory", Palette, Call),
    row("voice_to_gesture", Bespoke("Learn it under Say a recording"), Call),
    // Calibrate
    row("calibrate_tuning", Palette, Call),
    // Beats
    row("hold_beating_drone", Bespoke("START on the Pulse page"), Call),
    row("hold_beat_clocks", Palette, Call),
    // Search
    row("search_patch", Palette, Call),
    row("search_chain", Palette, Call),
    row("run_swarm", Palette, Call),
    row("search_propose", Palette, Call),
    // Cords
    row("suggest_patch_cables", Bespoke("a cord drawn between two jacks"), Call),
    row("verify_cords", Palette, Call),
    row("unplug_cord", Bespoke("unplug at a jack"), Call),
    // Program memory and the front panel
    row("read_program_slot", Palette, Call),
    row("write_program_slot", Bespoke("WRITE"), Call),
    row("program_change", Bespoke("program buttons"), Call),
    row("pull_edit_buffer", Bespoke("PULL"), Call),
    row("send_edit_buffer", Bespoke("SEND"), Call),
    row("compare_with_stored", Bespoke("A/B"), Call),
    row("morph_xy", Bespoke("XY pad"), Call),
    row("capture_corner", Bespoke("Capture A to D"), Call),
    row("select_midi_port", Bespoke("port picker"), Call),
    row("set_speaker_saver", Bespoke("Speaker saver"), Call),
    // Files
    row("export_gesture", Palette, Call),
    // Live policies
    row("run_policy", Bespoke("Stage's mode buttons"), Call),
    row("update_policy", Bespoke("SENSITIVITY and a running mode's own controls on Stage"), Call),
    row("replay_voice", Palette, Call),
    row("learn_character", Palette, Call),
    // Taste memory
    row("rate_sound", Palette, Call),
    row("propose_sound_idea", Bespoke("Sound Lab Invite reply"), Call),
    row("query_atlas", Bespoke("Sound Lab measured matches"), Call),
    row("explore_region", Bespoke("Sound Lab Measure"), Call),
    // Long-form recording
    act("record_session", "start", Bespoke("Record"), Call),
    act("record_session", "stop", Bespoke("Stop, where Record was"), Call),
    act("record_session", "status", Bespoke("the time under RECORD on Stage"), Call),
    row("replay_session", Palette, Call),
    // Settings
    row("get_settings", Bespoke("Settings window"), Call),
    row("set_settings", Bespoke("Settings window"), Call),
    row("list_audio_inputs", Bespoke("Settings window's input lists"), Call),
    // Performances
    act("performances", "list", Bespoke("the names under Kept performances in the Start window"), Call),
    act("performances", "save", Bespoke("Keep this performance"), Call),
    act("performances", "open", Bespoke("Open, beside a performance's name"), Call),
    act("performances", "export", Bespoke("Export, beside a performance's name"), Call),
    // Scenes
    act("scenes", "list", Bespoke("the names under SCENES in Stage's SET UP"), Call),
    act("scenes", "save", Bespoke("SAVE under SCENES"), Call),
    act("scenes", "recall", Bespoke("a scene's button under SCENES"), Call),
    act("scenes", "next", Bespoke("a pedal on Next scene, taught in the Set list window"), Call),
    act("scenes", "previous", Bespoke("a pedal on Previous scene, taught in the Set list window"), Call),
    act("scenes", "rename", Bespoke("Rename in the Set list window"), Call),
    act("scenes", "move", Bespoke("Up and Down in the Set list window"), Call),
    act("scenes", "forget", Bespoke("Forget in the Set list window"), Call),
    act("scenes", "bind", Bespoke("Learn in the Set list window"), Call),
    act("scenes", "unbind", Bespoke("Clear in the Set list window"), Call),
    act("scenes", "clock", Bespoke("OUTSIDE CLOCK in the Set list window"), Call),
    // Looper
    act("looper", "status", Bespoke("the time under LOOP on Stage"), Call),
    act("looper", "press", Bespoke("LOOP, the first button at the top of Stage"), Call),
    act("looper", "stop", Bespoke("Stop loop"), Call),
    act("looper", "undo", Bespoke("Undo layer"), Call),
    act("looper", "redo", Bespoke("Redo layer"), Call),
    act("looper", "clear", Bespoke("Clear loop"), Call),
    act("looper", "level", Bespoke("LEVEL under THE LOOP"), Call),
    act("looper", "save", Bespoke("Keep loop"), Call),
    act("looper", "time_output", Bespoke("Time it in the Settings window"), Call),
    // Sessions and jobs
    row("acquire_control", Window::Exempt(WINDOW_ALWAYS_WINS), Cli::Exempt(ONE_CALL_SESSION)),
    row("release_control", Window::Exempt(WINDOW_ALWAYS_WINS), Cli::Exempt(ONE_CALL_SESSION)),
    row("start_job", Palette, Call),
    row("get_job", Bespoke("Sound Lab measurement progress"), Alias("jobs")),
    row("cancel_job", Palette, Call),
];

/// The input fields whose values each get a row.
const SPLIT_FIELDS: [&str; 2] = ["action", "kind"];

/// The types inside a tool's input whose own `action` or `kind` needs no row, as (type, field) and
/// why: they are what the tool is given to play or run, and not a choice of what the tool does.
pub const NESTED_FIELDS: [(&str, &str, &str); 3] = [
    ("NoteCluster", "action", "a note in a trajectory's points is held or released: it is the music, and the tool plays it either way"),
    ("TrajectoryNoteEvent", "action", "a note event in a trajectory is held or released: it is the music, and the tool plays it either way"),
    ("PolicyMap", "kind", "a policy's map is linear or follows a pitch: it is a line of the policy, and the tool runs the whole policy"),
];

/// The parts of the tool whose input schema is `schema`, as (field, value): one for each value of
/// its `action` and of its `kind`, none when it has neither. Both are read from the tool's own
/// fields and from the branches a flattened enum adds beside them. The schema is the tool's own
/// (`Ps3300McpServer::full_input_schema`), since the one a client gets may point into another
/// tool's. An error, saying what to do, when no row can stand for what is there: values that
/// cannot be read, such as a plain string's, or a field deeper inside the input that
/// [`NESTED_FIELDS`] does not have.
pub fn parts_of(schema: &JsonObject) -> Result<Vec<(&'static str, String)>, String> {
    let roots = roots_of(schema)?;
    let mut parts = Vec::new();
    for field in SPLIT_FIELDS {
        let shapes: Vec<&Value> = roots.iter().filter_map(|r| r.get("properties")?.get(field)).collect();
        let mut values = Vec::new();
        for shape in &shapes {
            enum_values(shape, schema, &mut values)
                .map_err(|e| format!("the values of {field} cannot be read: {e}. Make it an enum, so each value can have a row"))?;
        }
        if values.is_empty() && !shapes.is_empty() {
            return Err(format!("{field} has no values. Give its enum one, or take the field out"));
        }
        // Two branches may both name a value, and it is one thing with one row.
        let mut seen = BTreeSet::new();
        parts.extend(values.into_iter().filter(|v| seen.insert(v.clone())).map(|v| (field, v)));
    }
    if let Some((at, field)) = nested_fields(schema)?.into_iter().find(|(at, field)| !NESTED_FIELDS.iter().any(|(t, f, _)| t == at && f == field)) {
        return Err(format!(
            "{field} lies inside {at}, where no row can stand for its values. Move it to the tool's own fields, or list {at} in NESTED_FIELDS with why it needs no row"
        ));
    }
    Ok(parts)
}

/// The definition `shape` points to by name, as (name, definition), or `None` when it points to
/// nothing. An error when the tool's own schema does not have it.
fn pointed_to<'a>(shape: &'a Value, schema: &'a JsonObject) -> Result<Option<(&'a str, &'a Value)>, String> {
    let Some(at) = shape.get("$ref").and_then(Value::as_str) else { return Ok(None) };
    let target = at.strip_prefix("#/$defs/").and_then(|name| Some((name, schema.get("$defs")?.get(name)?)));
    target.map(Some).ok_or_else(|| format!("{at} is not in the tool's own schema"))
}

/// The objects whose fields together are the tool's own: the schema itself, and each branch under
/// its `oneOf`, `anyOf` and `allOf`, which is where schemars writes a flattened enum.
fn roots_of(schema: &JsonObject) -> Result<Vec<&JsonObject>, String> {
    let (mut roots, mut at, mut seen) = (vec![schema], 0, BTreeSet::new());
    while let Some(root) = roots.get(at).copied() {
        at += 1;
        for branch in ["oneOf", "anyOf", "allOf"].iter().filter_map(|k| root.get(*k)?.as_array()).flatten() {
            let shape = match pointed_to(branch, schema)? {
                Some((name, _)) if !seen.insert(name) => continue,
                Some((_, target)) => target,
                None => branch,
            };
            roots.extend(shape.as_object());
        }
    }
    Ok(roots)
}

/// Every `action` and `kind` below the tool's own fields, each with the name of the type that has
/// it, or of the field it stands under when the type has no name.
fn nested_fields(schema: &JsonObject) -> Result<BTreeSet<(String, &'static str)>, String> {
    let (mut found, mut seen) = (BTreeSet::new(), BTreeSet::new());
    for root in roots_of(schema)? {
        for (field, shape) in root.get("properties").and_then(Value::as_object).into_iter().flatten() {
            if !SPLIT_FIELDS.contains(&field.as_str()) {
                nested_in(shape, field, schema, &mut seen, &mut found)?;
            }
        }
    }
    Ok(found)
}

/// Adds to `found` the split fields of `shape`, which is `name`, and of all that lies inside it.
fn nested_in<'a>(
    shape: &'a Value,
    name: &'a str,
    schema: &'a JsonObject,
    seen: &mut BTreeSet<&'a str>,
    found: &mut BTreeSet<(String, &'static str)>,
) -> Result<(), String> {
    if let Some((target, inside)) = pointed_to(shape, schema)?
        && seen.insert(target)
    {
        nested_in(inside, target, schema, seen, found)?;
    }
    match shape {
        Value::Array(items) => items.iter().try_for_each(|item| nested_in(item, name, schema, seen, found)),
        Value::Object(keys) => {
            for (key, value) in keys {
                match (key.as_str(), value.as_object()) {
                    ("properties", Some(fields)) => {
                        found.extend(SPLIT_FIELDS.into_iter().filter(|f| fields.contains_key(*f)).map(|f| (name.to_string(), f)));
                        fields.iter().try_for_each(|(field, inner)| nested_in(inner, field, schema, seen, found))?;
                    }
                    // Values, not shapes.
                    ("default" | "examples" | "enum" | "const", _) => {}
                    _ => nested_in(value, name, schema, seen, found)?,
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Every string `shape` allows, added to `values`. schemars writes an enum as `enum`, as a `const`
/// for each variant with a doc of its own, or as a mix of the two under `oneOf`, and an optional
/// one as `anyOf` with null.
fn enum_values(shape: &Value, schema: &JsonObject, values: &mut Vec<String>) -> Result<(), String> {
    if let Some((_, target)) = pointed_to(shape, schema)? {
        return enum_values(target, schema, values);
    }
    if let Some(choices) = ["oneOf", "anyOf"].iter().find_map(|k| shape.get(k)?.as_array()) {
        return choices.iter().try_for_each(|c| enum_values(c, schema, values));
    }
    if shape.get("type").and_then(Value::as_str) == Some("null") {
        return Ok(());
    }
    let listed = shape.get("enum").and_then(Value::as_array).cloned().or_else(|| shape.get("const").map(|v| vec![v.clone()]));
    for v in listed.ok_or_else(|| format!("no enum in {shape}"))? {
        match v {
            Value::Null => {}
            Value::String(s) => values.push(s),
            other => return Err(format!("{other} is not a string")),
        }
    }
    Ok(())
}

/// What is wrong with `manifest` as the rows of `tools`, each a name and its own input schema: a
/// tool, action or kind with no row, a row for one the tools do not have, or one with two rows.
/// Each line says what to do about it.
pub fn row_faults(manifest: &[Capability], tools: &[(String, JsonObject)]) -> Vec<String> {
    let named = |tool: &str, part: &Option<(&str, String)>| part.as_ref().map_or_else(|| tool.to_string(), |(f, v)| format!("{tool} {f} {v}"));
    let mut faults = Vec::new();
    let (mut wanted, mut unread) = (BTreeSet::new(), BTreeSet::new());
    for (tool, schema) in tools {
        match parts_of(schema) {
            Err(e) => {
                faults.push(format!("{tool}: {e}"));
                unread.insert(tool.as_str());
            }
            Ok(parts) if parts.is_empty() => {
                wanted.insert(named(tool, &None));
            }
            Ok(parts) => wanted.extend(parts.into_iter().map(|p| named(tool, &Some(p)))),
        }
    }
    let mut rows = BTreeSet::new();
    // The rows of a tool that cannot be read are left alone: the fault above is the one to mend.
    for c in manifest.iter().filter(|c| !unread.contains(c.tool)) {
        let name = named(c.tool, &c.part.field_and_value().map(|(f, v)| (f, v.to_string())));
        if !rows.insert(name.clone()) {
            faults.push(format!("{name} has two rows: keep one"));
        }
    }
    faults.extend(wanted.difference(&rows).map(|n| format!("{n} has no row: say in MANIFEST where a person reaches it")));
    faults.extend(rows.difference(&wanted).map(|n| format!("{n} has a row and the server has no such thing: take the row out")));
    faults
}

#[cfg(test)]
mod tests {
    use rmcp::schemars::{self, JsonSchema, schema_for};
    use serde_json::json;

    use super::*;

    fn schema(v: Value) -> JsonObject {
        v.as_object().unwrap().clone()
    }

    /// One row per tool the server registers, or per action or kind of it, and no row for what
    /// it does not have.
    #[test]
    fn the_manifest_has_one_row_per_tool_action_and_kind() {
        use crate::server::Ps3300McpServer;
        let tools: Vec<(String, JsonObject)> =
            Ps3300McpServer::tool_names().iter().map(|n| (n.clone(), (*Ps3300McpServer::full_input_schema(n).unwrap()).clone())).collect();
        assert_eq!(row_faults(MANIFEST, &tools), Vec::<String>::new());
    }

    /// Each way schemars writes an enum is read whole, a tool with both fields is split by both,
    /// and a field whose values cannot be listed is an error rather than a tool with no parts.
    #[test]
    fn every_value_of_an_action_and_a_kind_is_read() {
        let both = schema(json!({
            "properties": {
                "action": { "$ref": "#/$defs/A" },
                "kind": { "anyOf": [{ "$ref": "#/$defs/K" }, { "type": "null" }] },
                "mode": { "enum": ["not", "split"] },
            },
            "$defs": {
                "A": { "oneOf": [{ "type": "string", "enum": ["start", "stop"] }, { "type": "string", "const": "list" }] },
                "K": { "type": "string", "enum": ["clip", "gesture"] },
            },
        }));
        let read: Vec<String> = parts_of(&both).unwrap().into_iter().map(|(f, v)| format!("{f} {v}")).collect();
        assert_eq!(read, ["action start", "action stop", "action list", "kind clip", "kind gesture"]);
        assert_eq!(parts_of(&schema(json!({ "properties": { "mode": { "type": "string" } } }))), Ok(vec![]));
        for unread in [json!({ "type": "string" }), json!({ "enum": [] }), json!({ "$ref": "#/$defs/Gone" }), json!({ "$ref": "#/tools/other/A" })] {
            assert!(parts_of(&schema(json!({ "properties": { "action": unread } }))).is_err(), "{unread}");
        }
    }

    /// The two shapes a kind can take off the tool's own fields, written by schemars itself: a
    /// flattened enum is read, and one inside a field is an error that names its type.
    #[test]
    fn a_kind_in_a_flattened_enum_is_read_and_one_deeper_is_refused() {
        #[derive(JsonSchema)]
        #[serde(tag = "kind", rename_all = "lowercase")]
        #[expect(dead_code, reason = "read by schemars alone")]
        enum Target {
            Tape,
            Disk { size: u32 },
        }
        #[derive(JsonSchema)]
        #[expect(dead_code, reason = "read by schemars alone")]
        struct Flat {
            action: Option<Way>,
            #[serde(flatten)]
            target: Target,
        }
        #[derive(JsonSchema)]
        #[expect(dead_code, reason = "read by schemars alone")]
        struct Deep {
            targets: Vec<Option<Target>>,
        }
        #[derive(JsonSchema)]
        #[serde(rename_all = "lowercase")]
        #[expect(dead_code, reason = "read by schemars alone")]
        enum Way {
            Up,
        }
        let written = |s: schemars::Schema| schema(s.to_value());
        let read: Vec<String> = parts_of(&written(schema_for!(Flat))).unwrap().into_iter().map(|(f, v)| format!("{f} {v}")).collect();
        assert_eq!(read, ["action up", "kind tape", "kind disk"]);
        let deep = parts_of(&written(schema_for!(Deep))).unwrap_err();
        assert!(deep.starts_with("kind lies inside Target,"), "{deep}");

        // The same through each word for a branch, by name, and in an object with no name.
        for word in ["oneOf", "anyOf", "allOf"] {
            let flat = schema(json!({
                word: [{ "$ref": "#/$defs/T" }, { "properties": { "kind": { "const": "disk" } } }],
                "$defs": { "T": { "properties": { "kind": { "const": "tape" } }, "allOf": [{ "$ref": "#/$defs/T" }] } },
            }));
            let mut read: Vec<String> = parts_of(&flat).unwrap().into_iter().map(|(_, v)| v).collect();
            read.sort();
            assert_eq!(read, ["disk", "tape"], "{word}");
        }
        let unnamed = parts_of(&schema(json!({ "properties": { "target": { "properties": { "kind": { "enum": ["tape"] } } } } }))).unwrap_err();
        assert!(unnamed.starts_with("kind lies inside target,"), "{unnamed}");
    }

    /// Every type let off a row is one some tool still takes, with a reason.
    #[test]
    fn every_nested_field_let_off_is_there_and_says_why() {
        use crate::server::Ps3300McpServer;
        let mut there = BTreeSet::new();
        for tool in Ps3300McpServer::tool_names() {
            there.extend(nested_fields(&Ps3300McpServer::full_input_schema(tool).unwrap()).unwrap());
        }
        let listed: BTreeSet<(String, &str)> = NESTED_FIELDS.iter().map(|(at, field, _)| (at.to_string(), *field)).collect();
        assert_eq!(there, listed);
        assert!(NESTED_FIELDS.iter().all(|(_, _, why)| why.len() > 20));
    }

    /// A kind is keyed apart from an action with the same name, and a missing row, a row too many
    /// and a second row are each named.
    #[test]
    fn a_missing_a_stale_and_a_double_row_are_each_named() {
        let kind = |k| Capability { tool: "perform", part: Part::Kind(k), window: Palette, cli: Call };
        let tools = [(
            "perform".to_string(),
            schema(json!({ "properties": { "action": { "enum": ["start", "clip"] }, "kind": { "enum": ["clip"] } } })),
        )];
        let whole = [act("perform", "start", Palette, Call), act("perform", "clip", Palette, Call), kind("clip")];
        assert_eq!(row_faults(&whole, &tools), Vec::<String>::new());
        let missing = row_faults(&whole[..2], &tools);
        assert!(missing.len() == 1 && missing[0].starts_with("perform kind clip has no row"), "{missing:?}");
        let stale = row_faults(&[whole[0], whole[1], whole[2], row("perform", Palette, Call)], &tools);
        assert!(stale.len() == 1 && stale[0].starts_with("perform has a row and"), "{stale:?}");
        let double = row_faults(&[whole[0], whole[1], whole[2], whole[2]], &tools);
        assert_eq!(double, ["perform kind clip has two rows: keep one"]);
        let unread = row_faults(&whole, &[("perform".to_string(), schema(json!({ "properties": { "action": { "type": "string" } } })))]);
        assert!(unread.len() == 1 && unread[0].contains("Make it an enum"), "{unread:?}");
    }
}
