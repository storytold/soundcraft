//! Agent signatures intentionally require concrete targets where the menu falls back to a selection.
use super::{PAGE, SoundApp, Tool, Value, id, integer, json, offset, schema, short, title};
use soundcraft_model::{ChannelFormat, ClipContent, ClipId, TrackId};
use soundcraft_time::{MAX_POSITION, TICKS_PER_QUARTER};

const COMMANDS: &str = "audiosuite.process clips:cs process:s ?params:params
track.input tracks:ts input:s
automation.clear track:t param:s start:time end:time
automation.clip_gain_to_volume tracks:ts start:time end:time
automation.copy_to_send tracks:ts send:slot
automation.set_point track:t param:s at:time value:f
automation.thin tracks:ts tolerance:f
automation.volume_to_clip_gain tracks:ts start:time end:time
automation.write_range track:t param:s start:time end:time value:f
clip.auto_rename clips:cs name:s ?number:u ?zeros:u ?suffix:s
clip.bring_to_front clips:cs
clip.color clips:cs color:rgb
clip.edit_lock clips:cs
clip.effects_bypass clips:cs value:b
clip.effects_set clips:cs params:params
clip.elastic_properties clips:cs ratio:f
clip.gain clips:cs db:f
clip.group clips:cs
clip.identify_sync_point clip:c at:time
clip.loop clips:cs count:pos
clip.place_source source:u track:t at:time
clip.quantize_to_grid clips:cs
clip.rating clips:cs rating:u
clip.remove_sync_point clips:cs
clip.rename clip:c name:s
clip.send_to_back clips:cs
clip.time_lock clips:cs
clip.ungroup clips:cs
clip.unloop clips:cs mode:s
edit.duplicate tracks:ts start:time end:time
edit.fades_create clip:c side:s length:pos ?shape:s ?curvature:f
edit.fades_delete tracks:ts start:time end:time
edit.move_clips clips:cs to:time ?track:t
edit.mute_clips clips:cs
edit.separate tracks:ts at:time
edit.separate_on_grid tracks:ts start:time end:time
edit.trim_clip clip:c ?start:time ?end:time
event.add_key_change key:s ?at:time
event.change_duration clips:cs set:pos
event.change_velocity clips:cs set:vel
event.extract_chords tracks:ts start:time end:time
event.flatten_performance clips:cs
event.identify_beat start:time end:time bars:pos ?beats:u
event.meter numerator:pos denominator:pos ?at:time
event.quantize clips:cs ?grid:s ?strength:f ?swing:f
event.remove_duplicate_notes clips:cs
event.restore_performance clips:cs
event.tempo bpm:f ?at:time
event.tempo_constant bpm:f start:time end:time
event.tempo_linear start:time end:time ?start_bpm:f end_bpm:f ?resolution:s
event.tempo_parabolic start:time end:time ?start_bpm:f end_bpm:f ?curvature:f ?resolution:s
event.tempo_remove at:time
event.tempo_s_curve start:time end:time ?start_bpm:f end_bpm:f ?resolution:s
event.transpose clips:cs semitones:i
markers.add name:s at:time ?kind:s ?ruler:u
markers.delete id:u
markers.edit id:u ?name:s ?comments:s ?at:time ?color:rgb
midi.note_delete clip:c indices:ids
midi.note_edit clip:c index:u ?pitch:pitch ?start_ticks:u ?length_ticks:pos ?velocity:vel
midi.notes_move clip:c indices:ids ?ticks:i ?semitones:i
mix.automation_mode tracks:ts mode:s
mix.insert track:t slot:slot plugin:s ?params:params
mix.insert_bypass track:t slot:slot value:b
mix.insert_move track:t from:slot to:slot
mix.insert_param track:t slot:slot param:s value:f
mix.insert_params track:t slot:slot params:params
mix.insert_remove track:t slot:slot
mix.instrument track:t plugin:s ?params:params
mix.instrument_param track:t param:s value:f
mix.mute tracks:ts value:b
mix.new_bus name:s ?format:channel_format
mix.pan tracks:ts pan:f ?index:u
mix.phase_invert tracks:ts value:b
mix.send track:t slot:slot bus:s ?level_db:f ?pre_fader:b
mix.send_level track:t slot:slot ?db:f ?pan:f ?mute:b ?pre_fader:b
mix.send_remove track:t slot:slot
mix.send_surround_pan track:t slot:slot ?x:f ?y:f ?z:f ?divergence:f ?center:f ?lfe_db:f ?clear:b
mix.solo tracks:ts value:b ?exclusive:b
mix.solo_safe tracks:ts value:b
mix.surround_pan tracks:ts ?x:f ?y:f ?z:f ?divergence:f ?center:f ?lfe_db:f ?clear:b
mix.trim tracks:ts db:f
mix.volume tracks:ts db:f
track.bypass_inserts tracks:ts bypass:b
track.change_width tracks:ts format:channel_format
track.coalesce_trim tracks:ts
track.color tracks:ts color:rgb
track.comments track:t comments:s
track.convert_aux_to_folder tracks:ts
track.create_click
track.delete tracks:ts
track.designate_target_playlist tracks:ts index:u
track.duplicate tracks:ts ?playlists:b ?automation:b ?inserts:b ?sends:b
track.elastic tracks:ts algorithm:s
track.group tracks:ts name:s ?edit:b ?mix:b
track.group_modify group:u ?tracks:ts ?name:s ?edit:b ?mix:b
track.group_toggle group:u
track.make_inactive tracks:ts inactive:b
track.move track:t to:u
track.move_to_folder tracks:ts folder:t
track.move_to_new_folder tracks:ts name:s
track.mute_sends tracks:ts mute:b
track.new name:s kind:s ?format:channel_format ?instrument:s ?count:pos ?timebase:s
track.object tracks:ts object:b
track.output tracks:ts output:s
track.playlist_duplicate track:t name:s
track.playlist_new track:t name:s
track.playlist_promote track:t playlist:u start:time end:time
track.playlist_select track:t index:u
track.remove_from_folder tracks:ts
track.rename track:t name:s
track.show_target_playlist tracks:ts
track.timebase tracks:ts ticks:b
track.trim_automation_write tracks:ts start:time end:time db:f
track.ungroup group:u
track.vca tracks:ts vca:t";

fn entry(id: &str) -> Option<&'static str> {
    COMMANDS.lines().find(|line| line.split_whitespace().next() == Some(id))
}

pub(super) fn tools() -> Vec<Tool> {
    let obj = json!({"type":"object"});
    let note = schema(
        &[("pitch", integer()), ("start_ticks", integer()), ("length_ticks", integer()), ("velocity", integer()), ("channel", integer())],
        &["pitch", "start_ticks", "length_ticks"],
    );
    vec![
        Tool::new("find_sound_command","Search native timeline, track, MIDI, mixer, effect, routing, conductor, playlist and automation tools. Includes exact parameter contract; use an ID as query for its details.",schema(&[("query",json!({"type":"string"})),("offset",integer())],&["query"]),false).section("Studio tools"),
        Tool::new("edit_sound_command","Apply one discovered native edit. Supply named targets and the documented typed fields; undo follows the project.",schema(&[("id",title()),("parameters",obj)],&["id","parameters"]),true).section("Studio tools"),
        Tool::new("read_sound_studio","Page through sources, buses, groups, tempo or meter; for a track read mixer, playlists, automation or points (lane index). No source audio is sent.",schema(&[("view",json!({"enum":["sources","buses","groups","tempo","meter","mixer","playlists","automation","points","clip","group_members"],"type":"string"})),("track",integer()),("clip",integer()),("group",integer()),("lane",integer()),("offset",integer())], &["view"]),false).section("Studio tools"),
        Tool::new("list_sound_plugins","List built-in effects and instruments, or give an exact ID for parameter names, ranges and defaults. Use offset for additional entries.",schema(&[("plugin",title()),("offset",integer())],&[]),false).section("Instruments"),
        Tool::new("create_midi_region","Place an empty MIDI region in free space on a MIDI/instrument track. Start and length are musical ticks from session start. Returns clip ID and ticks per quarter.",schema(&[("track",integer()),("start_ticks",integer()),("length_ticks",integer())], &["track","start_ticks","length_ticks"]),true).section("Composition"),
        Tool::new("write_midi_phrase","Write up to 512 notes/chords into one MIDI clip as one undoable edit. Times are clip-local ticks, pitch 0–127, velocity 1–127, channel 0–15. Inspect afterwards for sorted indices.",schema(&[("clip",integer()),("notes",json!({"type":"array","minItems":1,"maxItems":512,"items":note}))], &["clip","notes"]),true).section("Composition"),
        Tool::new("read_piano_roll","Read notes by index with clip-local timing and ticks per quarter.",schema(&[("clip",integer()),("offset",integer())],&["clip"]),false).section("Composition"),
    ]
}

fn find(p: &Value) -> Result<Value, String> {
    let q = p["query"].as_str().ok_or("Missing search text")?.to_lowercase();
    let skip = offset(p)?;
    let mut rows = Vec::new();
    let mut total = 0;
    for s in soundcraft_engine::command_specs() {
        let Some(signature) = entry(s.id) else { continue };
        let channel_format = signature.contains(":channel_format");
        let text = format!("{} {} {} {}", s.id, s.label, s.menu.join(" "), if channel_format { "channel format mono stereo surround" } else { "" })
            .to_lowercase();
        if !q.split_whitespace().all(|w| text.contains(w)) {
            continue;
        }
        if total >= skip && rows.len() < 24 {
            let mut row = json!({"id":s.id,"label":s.label,"menu":s.menu,"fields":signature,"native_help":s.params});
            if channel_format {
                row["channel_formats"] = json!(ChannelFormat::ALL.map(ChannelFormat::label).as_slice());
            }
            rows.push(row);
        }
        total += 1;
    }
    Ok(
        json!({"commands":rows,"total":total,"offset":skip,"legend":"? optional; t/c: track/clip ID, ts/cs: nonempty ID list, ids: note indices, time: absolute samples; s string, b boolean, i signed, u nonnegative, pos positive, f numeric, slot 0–9, rgb three bytes, params numeric map"}),
    )
}

fn validate(app: &SoundApp, command: &str, args: &Value) -> Result<(), String> {
    let fields = entry(command).ok_or("Undiscovered or unavailable sound command")?.split_whitespace().skip(1);
    let obj = args.as_object().filter(|_| args.to_string().len() <= 32768).ok_or("Expected a parameter object under 32 KiB")?;
    if let Some(k) = obj.keys().find(|k| !fields.clone().any(|f| f.trim_start_matches('?').split(':').next() == Some(k.as_str()))) {
        return Err(format!("Unknown parameter {k} for {command}"));
    }
    let s = app.engine.session();
    let track = |v: &Value| v.as_u64().is_some_and(|n| s.track(TrackId(n)).is_some());
    let clip = |v: &Value| {
        v.as_u64().is_some_and(|n| {
            s.tracks.iter().any(|t| {
                t.clips()
                    .iter()
                    .any(|c| c.id.0 == n && ((!c.edit_locked && !c.time_locked) || matches!(command, "clip.time_lock" | "clip.edit_lock")))
            })
        })
    };
    for field in fields {
        let (k, kind) = field.trim_start_matches('?').split_once(':').unwrap();
        let Some(v) = obj.get(k) else {
            if field.starts_with('?') {
                continue;
            }
            return Err(format!("{command} needs {k}"));
        };
        let uint = v.as_u64();
        let ok = match kind {
            "t" => track(v),
            "c" => clip(v),
            "ts" | "cs" | "ids" => v.as_array().is_some_and(|a| {
                !a.is_empty()
                    && a.len() <= 512
                    && a.iter().all(|x| match kind {
                        "ts" => track(x),
                        "cs" => clip(x),
                        _ => x.as_u64().is_some(),
                    })
            }),
            "i" => v.as_i64().is_some(),
            "u" => uint.is_some(),
            "slot" => uint.is_some_and(|n| n < 10),
            "time" => v.as_i64().is_some_and(|n| (0..=MAX_POSITION).contains(&n)),
            "pos" => v.as_i64().is_some_and(|n| n > 0),
            "pitch" => uint.is_some_and(|n| n < 128),
            "vel" => uint.is_some_and(|n| (1..128).contains(&n)),
            "f" => v.as_f64().is_some_and(f64::is_finite),
            "b" => v.is_boolean(),
            "s" => v.as_str().is_some_and(|s| !s.trim().is_empty() && s.len() <= 1024),
            "channel_format" => v.as_str().and_then(ChannelFormat::from_id).is_some(),
            "rgb" => v.as_array().is_some_and(|a| a.len() == 3 && a.iter().all(|x| x.as_u64().is_some_and(|n| n <= 255))),
            "params" => v.as_object().is_some_and(|o| o.len() <= 128 && o.values().all(|n| n.as_f64().is_some_and(f64::is_finite))),
            _ => false,
        };
        if !ok {
            return Err(format!("Invalid or unavailable {k} ({kind}) for {command}"));
        }
    }
    if let (Some(a), Some(b)) = (args["start"].as_i64(), args["end"].as_i64())
        && b <= a
    {
        return Err("End must follow start".into());
    }
    if let Some(plugin) = args.get("plugin").or_else(|| args.get("instrument")).and_then(Value::as_str) {
        let info = soundcraft_dsp::plugin_info(plugin).ok_or("Select a built-in from list_sound_plugins")?;
        if info.is_instrument != matches!(command, "track.new" | "mix.instrument") {
            return Err("Wrong plug-in kind for this slot".into());
        }
    }
    if command == "mix.new_bus"
        && let Some(name) = args["name"].as_str()
        && (s.bus_by_name(name).is_some() || s.track_by_name(name).is_some())
    {
        return Err("Choose a bus name not already used by a bus or track".into());
    }
    if matches!(command, "track.input" | "track.output") {
        let route = args[if command == "track.input" { "input" } else { "output" }].as_str().unwrap_or("");
        let reserved = ["none", "no input", "no output", "main", "master", "out 1-2"].contains(&route.to_ascii_lowercase().as_str());
        if !(route.eq_ignore_ascii_case("none")
            || (command == "track.output" && route.eq_ignore_ascii_case("main"))
            || (!reserved && s.bus_by_name(route).is_some()))
        {
            return Err("Choose an existing session bus, none, or main output".into());
        }
    }
    if matches!(command, "clip.elastic_properties" | "clip.effects_set" | "clip.effects_bypass") {
        let cs = args["clips"].as_array().ok_or("Name the audio clip(s)")?;
        if command == "clip.elastic_properties" && (cs.len() != 1 || !args["ratio"].as_f64().is_some_and(|v| (0.05..=20.).contains(&v))) {
            return Err("Stretch one clip per edit; ratio 0.05–20".into());
        }
        if cs.iter().any(|v| {
            !s.find_clip(ClipId(v.as_u64().unwrap_or(0)))
                .is_some_and(|(_, c)| matches!(c.content,ClipContent::Audio{source,..} if s.pool.contains(source)))
        }) {
            return Err("Expected loaded audio".into());
        }
        if command == "clip.effects_set" {
            let params = args["params"].as_object().filter(|m| !m.is_empty()).ok_or("Expected clip effect parameters")?;
            for (key, value) in params {
                let valid = match key.split_once('.') {
                    Some((module, id)) => match module {
                        "eq" => Some("eq_7band"),
                        "comp" => Some("compressor"),
                        _ => None,
                    }
                    .and_then(soundcraft_dsp::plugin_info)
                    .and_then(|info| info.param(id))
                    .is_some_and(|pi| value.as_f64().is_some_and(|x| (f64::from(pi.min)..=f64::from(pi.max)).contains(&x))),
                    None => {
                        key == "gain"
                            && value
                                .as_f64()
                                .is_some_and(|x| (f64::from(soundcraft_dsp::MIN_DB)..=f64::from(soundcraft_mix::CLIP_FX_MAX_GAIN_DB)).contains(&x))
                    }
                };
                if !valid {
                    return Err(format!(
                        "Unsupported clip effect or value: {key}. Use gain, eq.<eq_7band parameter>, or comp.<compressor parameter>."
                    ));
                }
            }
        }
    }
    if command == "audiosuite.process" {
        let process = args["process"].as_str().unwrap_or("");
        if !soundcraft_dsp::plugin_info(process).is_some_and(|i| i.audiosuite && !i.is_instrument)
            && !matches!(
                process,
                "normalize"
                    | "reverse"
                    | "invert"
                    | "gain"
                    | "duplicate"
                    | "time_stretch"
                    | "pitch_shift"
                    | "varispeed"
                    | "speed_ramp"
                    | "dc_offset_removal"
            )
        {
            return Err("Select a built-in offline audio process".into());
        }
        if let Some(params) = args["params"].as_object() {
            let gain_db_path = process == "gain" && params.contains_key("db");
            for (k, n) in params {
                let v = n.as_f64().ok_or("Expected numeric audio parameter")?;
                let valid = match process {
                    "normalize" => k == "target_db" && (-144.0..=24.0).contains(&v),
                    "reverse" | "invert" | "duplicate" => false,
                    "gain" if gain_db_path => k == "db" && (-144.0..=96.0).contains(&v),
                    "time_stretch" => k == "ratio" && (0.25..=4.0).contains(&v),
                    "pitch_shift" => k == "semitones" && (-24.0..=24.0).contains(&v),
                    "varispeed" => k == "speed" && (0.25..=4.0).contains(&v),
                    "speed_ramp" => matches!(k.as_str(), "change" | "selection" | "fades") && (v == 0.0 || v == 1.0),
                    _ => soundcraft_dsp::plugin_info(process)
                        .and_then(|i| i.param(k))
                        .is_some_and(|pi| (f64::from(pi.min)..=f64::from(pi.max)).contains(&v)),
                };
                if !valid {
                    return Err(format!("Unsupported {process} setting: {k}={v}"));
                }
            }
        }
        for v in args["clips"].as_array().into_iter().flatten() {
            let loaded = s
                .find_clip(ClipId(v.as_u64().unwrap_or(0)))
                .is_some_and(|(_, c)| matches!(c.content, ClipContent::Audio{source,..} if s.pool.contains(source)));
            if !loaded {
                return Err("Audio processing requires a loaded audio clip".into());
            }
        }
    }
    if command == "clip.place_source" && !s.sources.iter().any(|v| Some(v.id.0) == args["source"].as_u64() && s.pool.contains(v.id)) {
        return Err("Source is not loaded in the session".into());
    }
    if command == "track.new"
        && (args.get("instrument").is_some() && args["kind"] != "instrument"
            || args.get("timebase").is_some() && !matches!(args["timebase"].as_str(), Some("ticks" | "samples")))
    {
        return Err("Use instrument only on an instrument track; timebase is ticks or samples".into());
    }
    if command == "track.new" && args["count"].as_u64().is_some_and(|n| n > 128) {
        return Err("Maximum 128 tracks per edit".into());
    }
    if command == "clip.loop" && args["count"].as_u64().is_some_and(|n| n > 256) {
        return Err("Maximum 256 loops per edit".into());
    }
    if command == "event.extract_chords"
        && args["tracks"].as_array().is_some_and(|ts| ts.iter().any(|v| !s.track(TrackId(v.as_u64().unwrap_or(0))).is_some_and(|t| t.kind.is_midi())))
    {
        return Err("Chord extraction needs explicit MIDI/instrument tracks".into());
    }
    if command.starts_with("event.")
        && let Some(cs) = args["clips"].as_array()
    {
        for v in cs {
            if !s.find_clip(ClipId(v.as_u64().unwrap_or(0))).is_some_and(|(_, c)| matches!(&c.content, ClipContent::Midi { .. })) {
                return Err("This note operation needs MIDI clips".into());
            }
        }
    }
    if command.starts_with("midi.") {
        let (_, c) = s.find_clip(ClipId(id(args, "clip")?)).ok_or("No such clip")?;
        let ClipContent::Midi { sequence } = &c.content else {
            return Err("Not a MIDI region".into());
        };
        for v in args.get("index").into_iter().chain(args["indices"].as_array().into_iter().flatten()) {
            let n = v.as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| sequence.notes.get(i)).ok_or("Note index outside piano roll")?;
            let (start, length) = match command {
                "midi.note_edit" => (args["start_ticks"].as_i64().unwrap_or(n.start), args["length_ticks"].as_i64().unwrap_or(n.length)),
                "midi.notes_move" => {
                    let pitch = i64::from(n.pitch).checked_add(args["semitones"].as_i64().unwrap_or(0)).ok_or("Pitch overflow")?;
                    if !(0..=127).contains(&pitch) {
                        return Err("Move would exceed MIDI pitch range".into());
                    }
                    (n.start.checked_add(args["ticks"].as_i64().unwrap_or(0)).ok_or("Note time overflow")?, n.length)
                }
                _ => continue,
            };
            if !soundcraft_engine::cmd::note_fits_clip(s, c, start, length) {
                return Err("Edit would put a note outside its audible region".into());
            }
        }
    }
    Ok(())
}

fn read_studio(app: &SoundApp, p: &Value) -> Result<Value, String> {
    let s = app.engine.session();
    let skip = offset(p)?;
    macro_rules! page {($a:expr,$f:expr)=>{{let a=&$a;json!({"total":a.len(),"offset":skip,"items":a.iter().enumerate().skip(skip).take(PAGE).map($f).collect::<Vec<_>>()})}};}
    Ok(match p["view"].as_str().ok_or("Missing view")? {
        "clip" => {
            let (_, c) = s.find_clip(ClipId(id(p, "clip")?)).ok_or("Unknown clip")?;
            json!({"id":c.id,"name":short(&c.name),"start":c.start,"end":c.end(),"length":c.length,"gain_db":c.gain_db,"gain_points":c.gain_env.len(),"fade_in":c.fade_in,"fade_out":c.fade_out,"edit_locked":c.edit_locked,"time_locked":c.time_locked,"muted":c.muted,"source_offset":c.source_offset()})
        }
        "group_members" => {
            let gid = id(p, "group")?;
            let group = s.groups.iter().find(|g| g.id.0 == gid).ok_or("Unknown group")?;
            page!(group.members, |(_, t)| json!(t))
        }
        "sources" => {
            page!(s.sources, |(_, x)| json!({"id":x.id,"name":short(&x.name),"channels":x.channels,"frames":x.frames,"loaded":s.pool.contains(x.id)}))
        }
        "buses" => page!(s.busses, |(_, b)| json!({"id":b.id,"name":short(&b.name),"format":b.format.label()})),
        "groups" => page!(s.groups, |(_, g)| json!({"id":g.id,"name":short(&g.name),"count":g.members.len(),"active":g.active})),
        "tempo" => page!(s.tempo.tempos(), |(_, x)| json!(x)),
        "meter" => page!(s.tempo.meters(), |(_, x)| json!(x)),
        v => {
            let t = s.track(TrackId(id(p, "track")?)).ok_or("Unknown track")?;
            match v {
                "mixer" => json!({"track":t.id,"instrument":t.instrument.as_ref().map(|i|json!({"id":i.plugin,"params":i.params})),
                    "inserts":t.mixer.inserts.iter().enumerate().filter_map(|(slot,i)|i.as_ref().map(|i|json!({"slot":slot,"plugin":i.plugin,"bypass":i.bypass,"params":i.params}))).collect::<Vec<_>>(),
                    "sends":t.mixer.sends.iter().enumerate().filter_map(|(slot,i)|i.as_ref().map(|i|json!({"slot":slot,"bus":i.target,"level_db":i.level_db,"pan":i.pan,"pre_fader":i.pre_fader,"mute":i.mute}))).collect::<Vec<_>>(),
                    "input":t.mixer.input,"output":t.mixer.output,"surround":t.mixer.surround,"mute":t.mixer.mute,"solo":t.mixer.solo,"mode":t.mixer.automation_mode.label(),"volume_db":t.mixer.volume_db,"pan":t.mixer.pan}),
                "playlists" => {
                    page!(t.playlists, |(i, l)| json!({"index":i,"active":i==t.active_playlist,"name":short(&l.name),"clips":l.clips.len()}))
                }
                "automation" => page!(t.automation, |(i, l)| json!({"lane":i,"param":l.param.label(),"enabled":l.enabled,"points":l.points.len()})),
                "points" => page!(t.automation.get(id(p, "lane")? as usize).ok_or("Unknown automation lane")?.points, |(_, p)| json!(p)),
                _ => return Err("Unknown studio view".into()),
            }
        }
    })
}

pub(super) fn call(app: &mut SoundApp, name: &str, p: &Value) -> Option<Result<Value, String>> {
    Some(match name {
        "find_sound_command" => find(p),
        "read_sound_studio" => read_studio(app, p),
        "edit_sound_command" => (|| {
            let cmd = p["id"].as_str().ok_or("Missing command ID")?;
            validate(app, cmd, &p["parameters"])?;
            app.run(cmd, p["parameters"].clone())
        })(),
        "list_sound_plugins" => (|| {
            let skip = offset(p)?;
            if let Some(id) = p.get("plugin") {
                let i = soundcraft_dsp::plugin_info(id.as_str().ok_or("Expected a plug-in ID")?).ok_or("No such built-in")?;
                Ok(
                    json!({"id":i.id,"name":i.name,"instrument":i.is_instrument,"total":i.params.len(),"parameters":i.params.iter().skip(skip).take(PAGE).collect::<Vec<_>>()}),
                )
            } else {
                let all = soundcraft_dsp::plugins();
                Ok(
                    json!({"total":all.len(),"plugins":all.iter().skip(skip).take(PAGE).map(|i|json!({"id":i.id,"name":i.name,"instrument":i.is_instrument,"category":i.category})).collect::<Vec<_>>()}),
                )
            }
        })(),
        "read_piano_roll" => (|| {
            let s = app.engine.session();
            let (_, c) = s.find_clip(ClipId(id(p, "clip")?)).ok_or("Unknown clip")?;
            let ClipContent::Midi { sequence } = &c.content else {
                return Err("Not a MIDI clip".into());
            };
            let skip = offset(p)?;
            Ok(json!({"total":sequence.notes.len(),"ticks_per_quarter":TICKS_PER_QUARTER,"start_sample":c.start,"length_samples":c.length,
                "notes":sequence.notes.iter().enumerate().skip(skip).take(PAGE).map(|(i,n)|json!({"index":i,"pitch":n.pitch,"channel":n.channel,"velocity":n.velocity,"start_ticks":n.start,"length_ticks":n.length})).collect::<Vec<_>>()}))
        })(),
        "write_midi_phrase" => app.run("midi.add_phrase", p.clone()),
        "create_midi_region" => (|| {
            let s = app.engine.session();
            let t = s.track(TrackId(id(p, "track")?)).filter(|t| t.kind.is_midi()).ok_or("Select a MIDI/instrument track")?;
            let start = p["start_ticks"].as_i64().filter(|n| *n >= 0).ok_or("Invalid start tick")?;
            let len = p["length_ticks"].as_i64().filter(|n| *n > 0).ok_or("Invalid length")?;
            let end = start.checked_add(len).filter(|n| *n <= s.tempo.samples_to_ticks(MAX_POSITION, s.sample_rate)).ok_or("Outside timeline")?;
            let (start, end) = (s.tempo.tick_to_samples(start, s.sample_rate), s.tempo.tick_to_samples(end, s.sample_rate));
            if end <= start || end > MAX_POSITION || t.clips().iter().any(|c| c.start < end && start < c.end()) {
                return Err("Choose an empty, positive-length interval on this track".into());
            }
            let mut result = app.run("midi.new_clip", json!({"track":t.id,"start":start,"end":end}))?;
            result["ticks_per_quarter"] = json!(TICKS_PER_QUARTER);
            Ok(result)
        })(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_resolve_to_distinct_native_edits() {
        let mut ids = std::collections::HashSet::new();
        for line in COMMANDS.lines() {
            let id = line.split_whitespace().next().unwrap();
            assert!(ids.insert(id), "{id}");
            assert!(soundcraft_engine::find_command(id).is_some_and(|c| c.undoable), "{id}");
        }
    }

    #[test]
    fn rejected_targets_never_fall_back_to_the_selection() {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let id = app.engine.session().tracks[0].id;
        assert!(validate(&app, "track.delete", &json!({"track":id})).is_err());
        assert!(validate(&app, "track.delete", &json!({"tracks":[]})).is_err());
        assert!(validate(&app, "track.input", &json!({"tracks":[id],"input":"In 1"})).is_err());
        assert!(validate(&app, "edit.mute_clips", &json!({"tracks":[id],"start":0,"end":1})).is_err());
        assert!(validate(&app, "mix.insert", &json!({"track":id,"slot":0,"plugin":"clap:unknown"})).is_err());
    }

    #[test]
    fn a_new_send_bus_has_an_unambiguous_name_and_format() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let name = "Wingman test bus";
        for format in ChannelFormat::ALL {
            assert!(validate(&app, "mix.new_bus", &json!({"name":name,"format":format.label()})).is_ok());
        }
        assert!(validate(&app, "mix.new_bus", &json!({"name":name})).is_ok());
        assert!(validate(&app, "mix.new_bus", &json!({"name":name,"format":"sereo"})).is_err());
        assert!(validate(&app, "mix.new_bus", &json!({"name":app.engine.session().tracks[0].name})).is_err());
        assert!(app.run("mix.new_bus", json!({"name":name,"format":"mono"})).is_ok());
        assert!(validate(&app, "mix.new_bus", &json!({"name":name.to_ascii_uppercase()})).is_err());
    }
}

#[cfg(test)]
#[test]
fn wingman_index_matches_native_command_access() {
    use std::collections::BTreeSet;
    let expected: BTreeSet<_> = COMMANDS.lines().filter_map(|line| line.split_whitespace().next()).map(|id| ("Edit", id)).collect();
    let index = include_str!("../../../../docs/wingman-commands.md");
    let documented: BTreeSet<_> = index
        .lines()
        .filter_map(|line| {
            let mut columns = line.strip_prefix("| ")?.strip_suffix(" |")?.split(" | ");
            let access = columns.next()?;
            if !matches!(access, "Read" | "Edit") {
                return None;
            }
            let ids = columns.nth(1)?;
            Some(ids.split(", ").map(move |id| (access, id.trim_matches('`'))))
        })
        .flatten()
        .collect();
    assert_eq!(expected, documented, "update documented native command IDs and access together");
}
