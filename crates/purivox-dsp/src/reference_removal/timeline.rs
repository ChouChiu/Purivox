use crate::error::{PurivoxError, Result};
use crate::reference_removal::models::{ClipKind, StageAnalysis, TimelineClip};

fn clip_kind_sort_key(kind: ClipKind) -> &'static str {
    match kind {
        ClipKind::Fragment => "fragment",
        ClipKind::Song => "song",
        ClipKind::Unmatched => "unmatched",
    }
}

fn unmatched_clips(duration: f64, occupied: &[TimelineClip]) -> Vec<TimelineClip> {
    let minimum_gap = 0.25;
    let mut sorted_occ: Vec<(f64, f64)> = occupied
        .iter()
        .map(|c| (c.stage_start, c.stage_end))
        .collect();
    sorted_occ.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (start, end) in sorted_occ {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        merged.push((start, end));
    }

    let mut gaps = Vec::new();
    let mut cursor = 0.0;
    for (start, end) in merged {
        if start - cursor >= minimum_gap
            && let Ok(gap) = TimelineClip::unmatched(cursor, start)
        {
            gaps.push(gap);
        }
        cursor = cursor.max(end);
    }
    if duration - cursor >= minimum_gap
        && let Ok(gap) = TimelineClip::unmatched(cursor, duration)
    {
        gaps.push(gap);
    }
    gaps
}

/// Order matched clips and the unmatched gaps between them into one track.
pub fn build_timeline(duration: f64, occupied: &[TimelineClip]) -> Vec<TimelineClip> {
    let mut all = occupied.to_vec();
    all.extend(unmatched_clips(duration, occupied));
    all.sort_by(|a, b| {
        a.stage_start
            .total_cmp(&b.stage_start)
            .then_with(|| clip_kind_sort_key(a.kind).cmp(clip_kind_sort_key(b.kind)))
    });
    all
}

fn rebuilt(analysis: &StageAnalysis, occupied: &[TimelineClip]) -> StageAnalysis {
    StageAnalysis {
        duration_seconds: analysis.duration_seconds,
        clips: build_timeline(analysis.duration_seconds, occupied),
        missing_sources: analysis.missing_sources.clone(),
    }
}

/// Insert a user-supplied clip the matcher could not find on its own.
pub fn add_manual_clip(analysis: &StageAnalysis, clip: TimelineClip) -> Result<StageAnalysis> {
    clip.validate()?;
    if clip.kind == ClipKind::Unmatched {
        return Err(PurivoxError::InvalidArgument(
            "a manual clip must reference a source".into(),
        ));
    }
    if clip.stage_end > analysis.duration_seconds {
        return Err(PurivoxError::InvalidArgument(
            "manual clip exceeds the stage duration".into(),
        ));
    }
    let mut occupied: Vec<TimelineClip> = analysis
        .clips
        .iter()
        .filter(|c| c.kind != ClipKind::Unmatched)
        .cloned()
        .collect();
    occupied.push(clip);
    Ok(rebuilt(analysis, &occupied))
}

/// Drop a manually added clip. Detected clips are disabled, never removed.
pub fn remove_manual_clip(analysis: &StageAnalysis, index: usize) -> Result<StageAnalysis> {
    let target = analysis
        .clips
        .get(index)
        .ok_or_else(|| PurivoxError::InvalidArgument("timeline index out of range".into()))?;
    if !target.manual {
        return Err(PurivoxError::InvalidArgument(
            "only manually added clips can be removed".into(),
        ));
    }
    let occupied: Vec<TimelineClip> = analysis
        .clips
        .iter()
        .enumerate()
        .filter(|(pos, c)| c.kind != ClipKind::Unmatched && *pos != index)
        .map(|(_, c)| c.clone())
        .collect();
    Ok(rebuilt(analysis, &occupied))
}

/// Apply one in-place edit to a clip, or return an error if the timeline cannot hold it.
pub fn edit_clip(
    analysis: &StageAnalysis,
    index: usize,
    enabled: Option<bool>,
    stage_range: Option<(f64, f64)>,
    source_range: Option<(f64, f64)>,
) -> Result<StageAnalysis> {
    let clip = analysis
        .clips
        .get(index)
        .ok_or_else(|| PurivoxError::InvalidArgument("timeline index out of range".into()))?;
    let unmatched = clip.kind == ClipKind::Unmatched;
    let mut updated = clip.clone();
    let mut changed = false;

    if let Some(en) = enabled {
        if unmatched {
            return Err(PurivoxError::InvalidArgument(
                "an unmatched clip cannot be enabled".into(),
            ));
        }
        updated.enabled = en;
        changed = true;
    }
    if let Some((start, end)) = stage_range {
        if end > analysis.duration_seconds {
            return Err(PurivoxError::InvalidArgument(
                "stage range exceeds duration".into(),
            ));
        }
        updated.stage_start = start;
        updated.stage_end = end;
        changed = true;
    }
    if let Some((start, end)) = source_range {
        if unmatched {
            return Err(PurivoxError::InvalidArgument(
                "an unmatched clip has no source range".into(),
            ));
        }
        updated.source_start = start;
        updated.source_end = end;
        changed = true;
    }

    if !changed {
        return Ok(analysis.clone());
    }
    updated.validate()?;
    let mut clips = analysis.clips.clone();
    clips[index] = updated;
    Ok(StageAnalysis {
        duration_seconds: analysis.duration_seconds,
        clips,
        missing_sources: analysis.missing_sources.clone(),
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn song_clip(start: f64, end: f64, manual: bool) -> TimelineClip {
        TimelineClip {
            kind: ClipKind::Song,
            stage_start: start,
            stage_end: end,
            source: Some(PathBuf::from("song.wav")),
            source_index: Some(0),
            source_start: 0.0,
            source_end: end - start,
            confidence: 0.9,
            enabled: true,
            manual,
            speed: 1.0,
        }
    }

    #[test]
    fn build_timeline_fills_gaps() {
        let clips = build_timeline(100.0, &[song_clip(10.0, 40.0, false)]);
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[0].kind, ClipKind::Unmatched);
        assert_eq!(clips[0].stage_start, 0.0);
        assert_eq!(clips[0].stage_end, 10.0);
        assert_eq!(clips[1].kind, ClipKind::Song);
        assert_eq!(clips[2].kind, ClipKind::Unmatched);
        assert_eq!(clips[2].stage_start, 40.0);
        assert_eq!(clips[2].stage_end, 100.0);
    }

    #[test]
    fn add_edit_remove_manual_clip_roundtrip() {
        let base = StageAnalysis {
            duration_seconds: 100.0,
            clips: build_timeline(100.0, &[]),
            missing_sources: vec![],
        };
        let added = add_manual_clip(&base, song_clip(10.0, 30.0, true)).unwrap();
        assert_eq!(added.clips.len(), 3);
        let edited = edit_clip(&added, 1, Some(false), Some((12.0, 28.0)), None).unwrap();
        assert!(!edited.clips[1].enabled);
        assert_eq!(edited.clips[1].stage_start, 12.0);
        let removed = remove_manual_clip(&edited, 1).unwrap();
        assert_eq!(removed.clips.len(), 1);
        assert_eq!(removed.clips[0].kind, ClipKind::Unmatched);
    }
}
