use cap_project::{
    AnimatedGradientConfig, BorderConfiguration, CaptionSettings, ClickSpringConfig,
    ClipTransitionType, FrameConfiguration, KeyboardSettings, ProjectConfiguration, ShapeKind,
    mask_effect_contract,
};
use serde_json::{Value, json};

pub(super) const TIMELINE_TRACKS: &[&str] = &[
    "segments",
    "transitions",
    "zoomSegments",
    "sceneSegments",
    "maskSegments",
    "textSegments",
    "captionSegments",
    "keyboardSegments",
    "audioSegments",
    "styleSegments",
    "imageSegments",
    "shapeSegments",
    "camera3dSegments",
];

fn entry(name: &str, example: Value, help: Value) -> Value {
    json!({"name":name, "example":example, "options":help})
}

fn append(name: &str, item: Value, help: Value) -> Value {
    entry(name, json!({"append":{(name):[item]}}), help)
}

fn entries(wallpapers: &[std::path::PathBuf]) -> Vec<Value> {
    let defaults = ProjectConfiguration::for_new_project();
    let mask = mask_effect_contract();
    let wallpaper = wallpapers
        .first()
        .cloned()
        .unwrap_or_else(|| "/path/to/wallpaper.jpg".into());
    vec![
        entry(
            "segments",
            json!({"set":{"timeline":{"segments":[
                {"recordingSegment":0,"start":0,"end":1,"timescale":1},
                {"recordingSegment":0,"start":2,"end":4,"timescale":2,"speedAudioMode":"maintainPitch","volume":1,"hideCursor":false}
            ]}}}),
            json!({
                "time":"Source seconds within recordingSegment. Reorder, split or trim by replacing this list. Output length is (end - start) / timescale.",
                "timescale":[0.25,8], "speedAudioMode":["mute","maintainPitch","matchSpeed"], "volume":[0,2],
                "optional":["name","volume","hideCursor","speedAudioMode","voiceEq"],
                "voiceEq":"See the voiceEq entry for presets and four-band settings."
            }),
        ),
        entry(
            "voiceEq",
            json!({"update":{"segments":[{"index":0,"set":{"voiceEq":{"preset":"broadcast","declick":"light"}}}]}}),
            json!({
                "scope":"Per timeline clip. Set voiceEq to null to remove it. De-click runs independently of enabled.",
                "presets":cap_project::VoiceEqPreset::ALL.map(cap_project::VoiceEq::from_preset),
                "declick":["off","light","strong"],"gainDb":cap_project::VoiceEq::GAIN_RANGE,
                "q":cap_project::VoiceEq::Q_RANGE,"highPassHz":cap_project::VoiceEq::HIGH_PASS_RANGE,
                "bandHz":cap_project::VoiceEqBandKind::ALL.map(cap_project::VoiceEqBandKind::hz_range)
            }),
        ),
        entry(
            "transitions",
            json!({"set":{"timeline":{"segments":[
            {"recordingSegment":0,"start":0,"end":1,"timescale":1},
            {"recordingSegment":0,"start":1,"end":2,"timescale":1}
        ],"transitions":[{"segmentIndex":1,"type":"push-left","duration":0.25}]}}}),
            json!({
                "type":ClipTransitionType::ALL.map(ClipTransitionType::wire_name),
                "timing":"Overlap into the indexed clip. At most half of either neighboring clip. New effects are saved with a legacy type and the selected effect."
            }),
        ),
        append(
            "zoomSegments",
            json!({"start":0,"end":1,"amount":1.6,"mode":{"manual":{"x":0.7,"y":0.3}}}),
            json!({
                "mode":["auto",{"manual":{"x":0.5,"y":0.5}}], "glideDirection":["none","left","right","up","down"],
                "glideSpeed":0.5,"instantAnimation":false,"edgeSnapRatio":0.25,
                "instantIn":false,"instantOut":false,
                "inSpeed":[cap_project::ZoomSegment::TRANSITION_SPEED_MIN,cap_project::ZoomSegment::TRANSITION_SPEED_MAX],
                "outSpeed":[cap_project::ZoomSegment::TRANSITION_SPEED_MIN,cap_project::ZoomSegment::TRANSITION_SPEED_MAX]
            }),
        ),
        append(
            "sceneSegments",
            json!({"start":0,"end":1,"mode":"floating","splitLayout":{"screenZoom":1.1,"cameraZoom":1.2}}),
            json!({
                "mode":["default","cameraOnly","hideCamera","splitScreen","floating"],
                "splitLayout":cap_project::SplitLayout::default(),"transitionIn":0.25,"transitionOut":0.25
            }),
        ),
        append(
            "maskSegments",
            json!({"start":0,"end":1,"maskType":"sensitive","center":{"x":0.5,"y":0.5},"size":{"x":0.4,"y":0.2},"fadeDuration":0}),
            json!({
                "maskType":["sensitive","highlight"],"pixelation":[mask.min_amount,mask.max_amount],
                "blur":"Add blurEncodingOffset to the pixelation amount to blur instead.", "blurEncodingOffset":mask.blur_encoding_offset,
                "feather":0,"opacity":1,"darkness":0,"fadeDuration":0,"track":0,"enabled":true,
                "keyframes":{"position":[{"time":0,"x":0.5,"y":0.5}],"size":[{"time":0,"x":0.4,"y":0.2}],"intensity":[{"time":0,"value":mask.default_amount}]}
            }),
        ),
        append(
            "textSegments",
            json!({"start":0,"end":1,"content":"A closer look","animationIn":"slideUp","animationOut":"fade"}),
            json!({
                "layout":["overlay","fullscreen","splitLeft","splitRight"],"fullscreen":"Holds the underlying footage and extends the output.",
                "animationInOrOut":["none","fade","slideUp","slideDown","slideLeft","slideRight","pop","zoom","bounce","wipe","words","letters","tracking","typewriter"],
                "backgroundStyle":["box","pill","highlight"],"align":["left","center","right"],"backgroundColor":"#202020","gradientColor":"#69ABFF"
            }),
        ),
        append(
            "shapeSegments",
            json!({"start":0,"end":1,"kind":"arrow","from":{"x":0.2,"y":0.3},"to":{"x":0.4,"y":0.5},"animationIn":"draw"}),
            json!({
                "kind": ShapeKind::ALL,"arrowHead":["filled","open","double"],"animationInOrOut":["none","fade","scale","draw"]
            }),
        ),
        append(
            "imageSegments",
            json!({"start":0,"end":1,"path":"content/images/logo.png","name":"Logo","size":{"x":0.2,"y":0.15}}),
            json!({"path":"Use project asset to copy an image and supply its returned path"}),
        ),
        append(
            "audioSegments",
            json!({"start":0,"end":1,"path":"assets/audio/music.wav","volumeDb":-12,"fadeIn":0.2,"fadeOut":0.3}),
            json!({"path":"Use project asset to copy audio and supply its returned path","trimStart":"Seconds into the source audio"}),
        ),
        append(
            "styleSegments",
            json!({"start":0,"end":1,"name":"Focus","overrides":{"background":{"padding":6},"camera":{"hide":true}}}),
            json!({
                "overrides":["background","camera","cursor","cameraOnlyPadding"],"scope":"Each supplied group replaces its global group for the interval."
            }),
        ),
        append(
            "camera3dSegments",
            json!({"start":0,"end":1,"properties":{"tiltY":12},"tracks":{"zoom":[{"time":0,"value":2.2},{"time":1,"value":2}]}}),
            json!({
                "blurMode":["none","radial","directional","tiltShift"],"tracks":["tiltX","tiltY","roll","rotateX","rotateY","fov","zoom","panX","panY","blurStrength","blurFalloff","blurFocusSize","blurFocusX","blurFocusY","blurAngle","blurDirPosition"],
                "keyframe":{"time":0,"value":1,"inEasing":[0.35,1],"outEasing":[0.65,0]},"units":"Track times relative to start. Angles in degrees. Zoom is camera distance."
            }),
        ),
        append(
            "captionSegments",
            json!({"id":"caption-1","start":0,"end":1,"text":"Welcome"}),
            json!({
                "time":"Source seconds across concatenated takes. Cap manages captions.sourceTimed and derives timeline.captionSegments after cuts and speed changes. Keep the original caption IDs to preserve word timing when reordering.",
                "words":[{"text":"Welcome","start":0,"end":1}],
                "update":"Changing text clears old word timings. Changing start or end adjusts the first or last word. Include matching words for precise timing. Edits that would reveal a word from a cut are rejected."
            }),
        ),
        entry(
            "keyboardSegments",
            json!({"set":{"keyboard":{"settings":{"enabled":true}}},"append":{"keyboardSegments":[{"id":"kb-edit-0-1","start":0,"end":1,"displayText":"⌘ K"}]}}),
            json!({"id":"Use unique kb-edit- IDs for manual overlays."}),
        ),
        append(
            "markers",
            json!({"id":"intro","recordingSegment":0,"time":0.5,"label":"Intro","color":"#418BFF"}),
            json!({"time":"Source seconds within recordingSegment. Markers follow their footage."}),
        ),
        entry(
            "background",
            json!({"set":{"background":{"padding":8,"rounding":12,"source":{"type":"gradient","from":[95,125,246],"to":[190,158,253],"angle":45}}}}),
            json!({
                "defaults":defaults.background,"paddingMode":["proportional","even"], "sources":[{"type":"color","value":[25,25,25],"alpha":255},{"type":"image","path":"content/background.png"},{"type":"wallpaper","path":wallpaper},{"type":"animatedGradient","config":AnimatedGradientConfig::default()}],
                "crop":{"position":{"x":0,"y":0},"size":{"x":1280,"y":720}},"displayPosition":{"x":0.5,"y":0.5},
                "border":BorderConfiguration::default(), "frame":FrameConfiguration::default(), "frameStyle":["none","macOS","windows","browser","macbook"],
                "frameTheme":["dark","light"],"roundingType":["squircle","rounded"],"notch":{"enabled":true,"width":0.12,"height":0.03,"x":0.44}
            }),
        ),
        entry(
            "camera",
            json!({"set":{"camera":{"position":{"x":"left","y":"bottom"},"size":28,"mirror":true}}}),
            json!({
                "defaults":defaults.camera,"shape":["square","source"],"position":{"x":["left","center","right"],"y":["top","bottom"]},
                "manualPosition":{"x":0.2,"y":0.8},"backgroundBlurMode":["off","light","heavy","remove"],"removeSupported":cfg!(target_os="macos")
            }),
        ),
        entry(
            "cameraPicture",
            json!({"set":{"cameraPicture":"content/images/portrait.png","camera":{"hide":false}}}),
            json!({"scope":"Use an imported image when the recording has no camera track. A recorded camera takes precedence.","path":"Project-relative image path from project asset. Set cameraPicture to null to remove it."}),
        ),
        entry(
            "cursor",
            json!({"set":{"cursor":{"size":120,"ripple":{"enabled":true},"motionBlur":0.6}}}),
            json!({
                "defaults":defaults.cursor,"type":["auto","macos","tahoe","windows"],"animationStyle":["slow","smooth","mellow","fast","custom"],
                "follow":["onPointer","trailing"],"pressAnimation":["quick","held"],"clickSoundType":["mouse","trackpad"],
                "interactionAnchors":true,"hoverAnchors":true,"clickSpring":ClickSpringConfig::default(),"motionBlur":"0–1. Shared with screenMotionBlur."
            }),
        ),
        entry(
            "audio",
            json!({"set":{"audio":{"improve":true,"micVolumeDb":2,"systemVolumeDb":-6}}}),
            json!({
                "defaults":defaults.audio,"micStereoMode":["stereo","monoL","monoR"],"isolation":["light","balanced","strong"]
            }),
        ),
        entry(
            "audioVisuals",
            json!({"set":{"audioVisuals":{"enabled":true,"style":"wave","color":"#3775E4","size":0.7}}}),
            json!({"scope":"Rendered on audio-only Studio recordings.","style":cap_project::AudioVisualizerStyle::ALL,
                "size":[cap_project::AudioVisualsConfiguration::MIN_SIZE,cap_project::AudioVisualsConfiguration::MAX_SIZE],"color":"#RRGGBB"}),
        ),
        entry(
            "colorCorrection",
            json!({"set":{"colorCorrection":{"screen":{"contrast":0.12,"temperature":0.08,"preset":"custom"}}}}),
            json!({
                "defaults":defaults.color_correction,"range":"Adjustments use -1 to 1. Intensity, fade, vignette and grain use 0 to 1. Preset is a label. Supply numeric values."
            }),
        ),
        entry(
            "captions",
            json!({"set":{"captions":{"settings":{"enabled":true,"position":"bottom-center"}}}}),
            json!({"settings":CaptionSettings::default(),"position":["top-left","top-center","top-right","bottom-left","bottom-center","bottom-right"],"fillerLanguage":"en","showFillerWords":false,
                "clear":"Set captions to null to clear and disable captions. Set captions.settings.enabled to false to hide them while keeping the text."}),
        ),
        entry(
            "keyboard",
            json!({"set":{"keyboard":{"settings":{"enabled":true}}}}),
            json!({"settings":KeyboardSettings::default(),"style":["auto","classic","macos","windows","linux"],
                "theme":["light","dark","retro"],"typingSplit":["words","keys","sentence"],"keySoundType":["mechanical","deep","laptop","typewriter"]}),
        ),
        entry(
            "aspectRatio",
            json!({"set":{"aspectRatio":"vertical"}}),
            json!({"values":[null,"wide","vertical","square","classic","tall","fiveByFour","threeByTwo","fourByFive"]}),
        ),
        entry(
            "screenMotionBlur",
            json!({"set":{"screenMotionBlur":0.45}}),
            json!({"range":[0,1],"linked":"cursor.motionBlur"}),
        ),
        entry(
            "screenMovementSpring",
            json!({"set":{"screenMovementSpring":defaults.screen_movement_spring}}),
            json!({"motionBlur":"Use cursor.motionBlur or screenMotionBlur."}),
        ),
        entry(
            "overlayOrder",
            json!({"set":{"overlayOrder":[{"kind":"text","track":0},{"kind":"shape","track":0}]}}),
            json!({"order":"Top first","kind":["text","shape","image","mask"]}),
        ),
        entry(
            "clips",
            json!({"set":{"clips":[{"index":0,"offsets":{"camera":0,"mic":0.03,"system_audio":0}}]}}),
            json!({"offsets":"Seconds per recording segment"}),
        ),
        entry(
            "annotations",
            json!({"append":{"annotations":[{"id":"a1","type":"rectangle","x":10,"y":20,"width":90,"height":50,"strokeColor":"#FFFFFF","strokeWidth":4,"fillColor":"#000000","opacity":1,"rotation":0}]}}),
            json!({"type":["arrow","circle","rectangle","text","mask","draw"],"scope":"Still image annotations. Use shapeSegments for video."}),
        ),
        entry(
            "hotkeys",
            json!({"set":{"hotkeys":{"show":true}}}),
            json!({"scope":"Legacy setting. Use keyboard for video keystrokes."}),
        ),
    ]
}

pub(crate) fn catalog(track: Option<&str>) -> Result<Value, String> {
    let wallpapers = if track.is_none_or(|name| name == "background") {
        crate::export::wallpapers()
    } else {
        Vec::new()
    };
    let mut entries = entries(&wallpapers);
    if let Some(name) = track {
        entries.retain(|entry| entry["name"] == name);
        if entries.is_empty() {
            return Err(format!(
                "Unknown effect '{name}'. Run project effects for available names"
            ));
        }
        let item = &mut entries[0];
        if name == "background" {
            item["options"]["wallpapers"] = json!(wallpapers);
            item["options"]["animatedGradient"] = json!(cap_project::animated_gradient_catalog());
        } else if name == "audioSegments" {
            item["options"]["bundledMusic"] = json!(crate::export::music_tracks());
        }
        if let Some(example) = item["example"]["append"][name].as_array()
            && TIMELINE_TRACKS.contains(&name)
            && name != "captionSegments"
        {
            let timeline = json!({"segments":[],"zoomSegments":[],(name):example});
            let model = serde_json::from_value::<cap_project::TimelineConfiguration>(timeline)
                .map_err(|e| e.to_string())?;
            item["expandedExample"] = json!(model)[name][0].take();
        }
    }
    Ok(json!({
        "operations":{
            "set":"Merge nested settings. Arrays replace whole lists. Use set.timeline.segments to cut or reorder footage. Existing output effects keep their timestamps.",
            "update":{"textSegments":[{"index":0,"set":{"content":"Revised title"}}]},
            "remove":{"zoomSegments":[0,2]},
            "append":{"zoomSegments":[{"start":0,"end":1,"amount":1.5,"mode":"auto"}]},
            "order":"set, update, remove, append. Indices are zero-based after set. Each edit is atomic. Use --dry-run and --if-revision from project inspect."
        },
        "time":"Seconds, end exclusive. Effects use edited output time unless specified. Coordinates are normalized from the top left unless specified.",
        "entries":entries
    }))
}
