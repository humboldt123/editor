//! Linked clips and detached audio. Clips that share a `link` id move, trim
//! and split together on the timeline (NLE style). "Detach audio" turns a
//! video clip's own sound into an `audio` layer with the same source and time
//! mapping, linked to the video, and mutes the video's audio; "reattach"
//! folds it back. Shared by the editor and `cutout detach-audio`.

use crate::mix::{AudioSpec, Bus, CutFade, LayerAudio};
use crate::scene::{Layer, LayerKind, Scene};
use crate::Track;
use anyhow::{anyhow, bail, Result};

/// Other layers sharing layer i's link (empty when it has none).
pub fn partners(scene: &Scene, i: usize) -> Vec<usize> {
    let Some(k) = scene.layers.get(i).and_then(|l| l.link.as_ref()) else { return vec![] };
    (0..scene.layers.len()).filter(|&j| j != i && scene.layers[j].link.as_ref() == Some(k)).collect()
}

/// `clips` plus every clip linked to one of them, sorted, no repeats.
pub fn with_partners(scene: &Scene, clips: &[usize]) -> Vec<usize> {
    let mut v: Vec<usize> = clips.to_vec();
    for &c in clips {
        v.extend(partners(scene, c));
    }
    v.sort();
    v.dedup();
    v
}

/// A link id no layer uses yet, from a base name.
pub fn fresh_link(scene: &Scene, base: &str) -> String {
    let used = |k: &str| scene.layers.iter().any(|l| l.link.as_deref() == Some(k));
    if !used(base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base}_{i}")).find(|k| !used(k)).unwrap()
}

/// Link the clips together (a fresh id), or, when they already all share
/// one link, unlink them. Returns true when they end up linked.
pub fn toggle_link(scene: &mut Scene, clips: &[usize]) -> bool {
    let clips: Vec<usize> = clips.iter().copied().filter(|&i| i < scene.layers.len()).collect();
    let first = clips.first().and_then(|&i| scene.layers[i].link.clone());
    let all_linked = first.is_some() && clips.iter().all(|&i| scene.layers[i].link == first);
    if all_linked {
        // unlink the whole link group, partners outside the selection too
        for l in &mut scene.layers {
            if l.link == first {
                l.link = None;
            }
        }
        return false;
    }
    if clips.len() < 2 {
        return false;
    }
    let k = fresh_link(scene, &format!("link_{}", scene.layers[clips[0]].id));
    for &i in &clips {
        scene.layers[i].link = Some(k.clone());
    }
    true
}

/// The audio layer detached from video layer i, if there is one.
pub fn detached_audio_of(scene: &Scene, i: usize) -> Option<usize> {
    if !matches!(scene.layers.get(i)?.kind, LayerKind::Baked(_)) {
        return None;
    }
    partners(scene, i).into_iter().find(|&j| matches!(scene.layers[j].kind, LayerKind::Audio(_)))
}

/// The video layer audio layer i was detached from, if it's still linked.
pub fn video_of(scene: &Scene, i: usize) -> Option<usize> {
    let LayerKind::Audio(a) = &scene.layers.get(i)?.kind else { return None };
    partners(scene, i).into_iter().find(|&j| matches!(&scene.layers[j].kind, LayerKind::Baked(b) if b.path == a.path))
}

/// Can layer i have its audio detached? Err says why not.
pub fn can_detach(scene: &Scene, root: &std::path::Path, i: usize) -> Result<()> {
    let l = scene.layers.get(i).ok_or_else(|| anyhow!("no layer {i}"))?;
    let LayerKind::Baked(b) = &l.kind else { bail!("{}: only video clips have audio to detach", l.id) };
    let p = std::path::Path::new(&b.path);
    if p.is_dir() || root.join(p).is_dir() {
        bail!("{}: {} is a frame folder, it has no audio", l.id, b.path);
    }
    if detached_audio_of(scene, i).is_some() {
        bail!("{}: its audio is already detached", l.id);
    }
    Ok(())
}

/// Detach video layer i's audio: a new `audio` layer right after it in the
/// list (so the mix adds it in the same order) on a new track just below it,
/// with the same source, `start`, `speed`, `clips`, `loop`, in/out, gain and
/// cut fades, on the voice bus, linked to the video. The video's audio is
/// muted (its settings kept). A video whose audio was off or muted gives a
/// muted (hidden) audio layer, so the mix doesn't change. Returns the new
/// layer's index.
pub fn detach_audio(scene: &mut Scene, root: &std::path::Path, i: usize) -> Result<usize> {
    can_detach(scene, root, i)?;
    scene.normalize_tracks();
    let v = &scene.layers[i];
    let LayerKind::Baked(b) = &v.kind else { unreachable!() };
    let la = v.audio.clone().unwrap_or_default();
    let audible = v.audio.as_ref().is_some_and(|a| !a.mute);
    let (fi, fo) = la.fades();
    let spec = AudioSpec {
        path: b.path.clone(),
        start: b.start,
        speed: b.speed,
        clips: b.clips.clone(),
        looped: b.looped,
        bus: Bus::Vo,
        gain_db: Track::constant(la.gain_db),
        fade_in: 0.0,
        fade_out: 0.0,
        cut_fade: CutFade::from_fades(fi, fo),
    };
    let link = match &v.link {
        Some(k) => k.clone(),
        None => fresh_link(scene, &v.id),
    };
    let vt = scene.track_of(i);
    let mut a: Layer = serde_json::from_value(serde_json::json!({"id": scene.fresh_id(&format!("{}_audio", v.id)), "type": "audio", "path": ""}))?;
    a.kind = LayerKind::Audio(spec);
    a.t_in = v.t_in;
    a.t_out = v.t_out;
    a.group = v.group.clone();
    a.hidden = v.hidden || !audible;
    a.link = Some(link.clone());
    a.track = Some(vt);
    // the audio takes the video's track number; the video and everything above move up one
    for l in &mut scene.layers {
        if let Some(t) = l.track.as_mut() {
            if *t >= vt {
                *t += 1;
            }
        }
    }
    let v = &mut scene.layers[i];
    v.link = Some(link);
    v.audio = Some(LayerAudio { mute: true, ..la });
    scene.layers.insert(i + 1, a);
    Ok(i + 1)
}

/// Fold a detached audio layer back into its video: i is either one. The
/// video's audio takes the audio layer's level and cut fades and is unmuted
/// (unless the audio layer was hidden); the audio layer goes. Returns the
/// video's index afterwards and notes on what the audio layer had that the
/// video's audio can't (moved timing, gain keys, head/tail fades, another bus).
pub fn reattach_audio(scene: &mut Scene, i: usize) -> Result<(usize, Vec<String>)> {
    let (vi, ai) = match &scene.layers.get(i).ok_or_else(|| anyhow!("no layer {i}"))?.kind {
        LayerKind::Baked(_) => (i, detached_audio_of(scene, i).ok_or_else(|| anyhow!("{}: no detached audio to reattach", scene.layers[i].id))?),
        LayerKind::Audio(_) => (video_of(scene, i).ok_or_else(|| anyhow!("{}: not linked to the video it came from", scene.layers[i].id))?, i),
        _ => bail!("{}: not a video or audio clip", scene.layers[i].id),
    };
    let mut notes = vec![];
    let al = scene.layers[ai].clone();
    let LayerKind::Audio(a) = &al.kind else { unreachable!() };
    let v = &scene.layers[vi];
    let LayerKind::Baked(b) = &v.kind else { unreachable!() };
    if (al.t_in - v.t_in).abs() > 1e-4 || al.t_out != v.t_out || a.start != b.start || a.speed != b.speed || a.clips != b.clips || a.looped != b.looped {
        notes.push("the audio had moved or been trimmed apart from the video; it follows the video again".into());
    }
    let gain = a.gain_db.eval(al.t_in);
    if a.gain_db.is_animated() || a.gain_db.has_expr() {
        notes.push(format!("gain keys dropped (kept {gain:.1} dB)"));
    }
    if a.fade_in > 0.0 || a.fade_out > 0.0 {
        notes.push("head/tail fades dropped".into());
    }
    if a.bus != Bus::Vo {
        notes.push(format!("back on the voice bus (was {})", a.bus.label().to_lowercase()));
    }
    let (fi, fo) = a.cut_fade.fades();
    let mut la = LayerAudio { mute: al.hidden, gain_db: gain, ..Default::default() };
    if fi == fo {
        la.fade = fi;
    } else {
        (la.fade_in, la.fade_out) = (Some(fi), Some(fo));
    }
    scene.layers[vi].audio = Some(la);
    scene.layers.remove(ai);
    let vi = if ai < vi { vi - 1 } else { vi };
    if partners(scene, vi).is_empty() {
        scene.layers[vi].link = None;
    }
    scene.normalize_tracks();
    Ok((vi, notes))
}

/// Split layer i at scene time t (and, with `linked`, every clip linked to
/// it that spans t). The second halves carry on where their media was and
/// share a new link among themselves. Returns the new layers' indices (the
/// one from i first); empty when t isn't inside clip i.
pub fn split(scene: &mut Scene, i: usize, t: f32, linked: bool) -> Vec<usize> {
    let dur = scene.duration;
    let inside = |l: &Layer| t > l.t_in + 1e-4 && t < l.end(dur) - 1e-4;
    if !scene.layers.get(i).is_some_and(inside) {
        return vec![];
    }
    let mut who = vec![i];
    if linked {
        who.extend(partners(scene, i).into_iter().filter(|&j| inside(&scene.layers[j])));
    }
    let new_link = (who.len() > 1).then(|| fresh_link(scene, scene.layers[i].link.as_deref().unwrap_or("link")));
    let mut out = vec![];
    for &j in &who {
        let mut b = scene.layers[j].clone();
        b.id = scene.fresh_id(&scene.layers[j].id);
        // the second half carries on where the media was (through speed and cuts)
        b.retime_in(t);
        b.link = new_link.clone();
        scene.layers[j].t_out = Some(t);
        scene.layers.push(b);
        out.push(scene.layers.len() - 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(json: &str) -> Scene {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn detach_copies_timing_and_mutes_the_video() {
        let mut s = scene(
            r#"{"duration": 10, "layers": [
            {"id": "bg", "type": "solid", "color": [0,0,0,255], "size": [10, 10], "track": 0},
            {"id": "face", "type": "baked", "path": "take.mp4", "in": 1, "out": 6, "start": 0.5, "speed": 1.25,
             "clips": [[2, 4], [7, 9]], "audio": {"gain_db": -3, "fade_in": 0.01}, "track": 1},
            {"id": "title", "type": "text", "text": "hi", "track": 2}]}"#,
        );
        let ai = detach_audio(&mut s, std::path::Path::new("/nonexistent"), 1).unwrap();
        assert_eq!(ai, 2);
        let (v, a) = (&s.layers[1], &s.layers[2]);
        assert_eq!(a.id, "face_audio");
        assert_eq!((a.t_in, a.t_out), (1.0, Some(6.0)));
        assert!(!a.hidden && a.link.is_some() && a.link == v.link);
        let LayerKind::Audio(sp) = &a.kind else { panic!() };
        assert_eq!((sp.start, sp.speed, sp.clips.len(), sp.bus), (0.5, 1.25, 2, Bus::Vo));
        assert_eq!(sp.gain_db.eval(3.0), -3.0);
        assert_eq!(sp.cut_fade.fades(), (0.01, 0.012));
        assert!(v.audio.as_ref().unwrap().mute);
        // the audio sits on the video's old track, the video and above move up
        assert_eq!((s.layers[0].track, a.track, v.track, s.layers[3].track), (Some(0), Some(1), Some(2), Some(3)));
        // same mapping: the audio plays the source the video's sound would
        for t in [1.0, 2.2, 3.9, 5.5] {
            assert_eq!(s.layers[1].source_spans(t, t + 0.3), s.layers[2].source_spans(t, t + 0.3));
        }
        // twice is an error; round trip through JSON keeps it all
        assert!(detach_audio(&mut s, std::path::Path::new("/nonexistent"), 1).is_err());
        let back: Scene = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.layers[2].type_name(), "audio");
        assert_eq!(back.layers[2].link, s.layers[2].link);
        assert!(back.layers[1].audio.as_ref().unwrap().mute);
        // reattach from the audio side: back to one layer, unmuted, same settings
        let (vi, notes) = reattach_audio(&mut s, 2).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!((vi, s.layers.len()), (1, 3));
        let la = s.layers[1].audio.as_ref().unwrap();
        assert_eq!((la.mute, la.gain_db, la.fades()), (false, -3.0, (0.01, 0.012)));
        assert!(s.layers[1].link.is_none());
    }

    #[test]
    fn silent_video_detaches_to_a_muted_clip() {
        let mut s = scene(r#"{"duration": 4, "layers": [{"id": "v", "type": "baked", "path": "x.mp4"}]}"#);
        detach_audio(&mut s, std::path::Path::new("/nonexistent"), 0).unwrap();
        assert!(s.layers[1].hidden && s.layers[0].audio.as_ref().unwrap().mute);
        let (_, notes) = reattach_audio(&mut s, 0).unwrap();
        assert!(notes.is_empty());
        assert!(s.layers[0].audio.as_ref().unwrap().mute);
    }

    #[test]
    fn linked_split_and_toggle() {
        let mut s = scene(r#"{"duration": 10, "layers": [{"id": "v", "type": "baked", "path": "x.mp4", "audio": {}}]}"#);
        detach_audio(&mut s, std::path::Path::new("/nonexistent"), 0).unwrap();
        let new = split(&mut s, 0, 4.0, true);
        assert_eq!(new.len(), 2);
        let (a, b) = (&s.layers[new[0]], &s.layers[new[1]]);
        assert!(a.link.is_some() && a.link == b.link && a.link != s.layers[0].link);
        assert_eq!((s.layers[0].t_out, s.layers[1].t_out), (Some(4.0), Some(4.0)));
        let LayerKind::Audio(sp) = &b.kind else { panic!() };
        assert_eq!((sp.start, b.t_in), (4.0, 4.0));
        // unlinked split leaves the partner alone
        let n = s.layers.len();
        assert_eq!(split(&mut s, 0, 2.0, false).len(), 1);
        assert_eq!(s.layers.len(), n + 1);
        assert_eq!(s.layers[1].t_out, Some(4.0));
        // toggle: linked pair unlinks, then links again under a new id
        assert!(!toggle_link(&mut s, &[new[0]]));
        assert!(s.layers[new[0]].link.is_none() && s.layers[new[1]].link.is_none());
        assert!(toggle_link(&mut s, &[new[0], new[1]]));
        assert_eq!(with_partners(&s, &[new[0]]), vec![new[0], new[1]]);
    }
}
