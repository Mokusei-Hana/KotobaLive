//! Video-only ASS overlay. Never touches the live overlay window or live ASR.
use super::*;
use player::Player;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    Off,
    OriginalOnly,
    TranslatedOnly,
    #[default]
    Bilingual,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Style {
    font_family: String,
    font_size: u8,
    translation_size: u8,
    original_color: String,
    translation_color: String,
    outline_color: String,
    outline_width: u8,
    bottom_margin: u16,
    bold: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font_family: "Microsoft YaHei UI".into(),
            font_size: 36,
            translation_size: 30,
            original_color: "#FFFFFF".into(),
            translation_color: "#FFE49A".into(),
            outline_color: "#111111".into(),
            outline_width: 2,
            bottom_margin: 40,
            bold: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub mode: DisplayMode,
    pub style: Style,
}

impl Settings {
    pub fn validate(&self) -> AppResult<()> {
        let s = &self.style;
        if s.font_family.trim().is_empty()
            || s.font_family.len() > 128
            || s.font_family
                .chars()
                .any(|c| c.is_control() || matches!(c, '\\' | '{' | '}'))
        {
            return Err(invalid("Invalid video subtitle font family"));
        }
        for color in [&s.original_color, &s.translation_color, &s.outline_color] {
            if color.len() != 7
                || !color.starts_with('#')
                || !color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            {
                return Err(invalid("Expected a #RRGGBB subtitle color"));
            }
        }
        if !(10..=120).contains(&s.font_size)
            || !(10..=120).contains(&s.translation_size)
            || s.outline_width > 10
            || s.bottom_margin > 360
        {
            return Err(invalid("Video subtitle style out of range"));
        }
        Ok(())
    }

    fn ass(&self, cue: &Cue, width: u32) -> Option<String> {
        let s = &self.style;
        let mut lines = Vec::new();
        if matches!(
            self.mode,
            DisplayMode::OriginalOnly | DisplayMode::Bilingual
        ) {
            lines.push(line(&cue.text, s.font_size, &s.original_color));
        }
        if matches!(
            self.mode,
            DisplayMode::TranslatedOnly | DisplayMode::Bilingual
        ) {
            if let Some(text) = cue.translation.as_deref().filter(|s| !s.trim().is_empty()) {
                lines.push(line(text, s.translation_size, &s.translation_color));
            }
        }
        if lines.is_empty() {
            return None;
        }
        Some(format!(
            r"{{\an2\pos({},{})\fn{}\b{}\bord{}\3c&H{}&\shad0}}{}",
            width / 2,
            720 - s.bottom_margin,
            s.font_family,
            u8::from(s.bold),
            s.outline_width,
            bgr(&s.outline_color),
            lines.join(r"\N"),
        ))
    }
}

fn bgr(rgb: &str) -> String {
    format!("{}{}{}", &rgb[5..7], &rgb[3..5], &rgb[1..3])
}

fn line(text: &str, size: u8, color: &str) -> String {
    // A word joiner breaks literal \N / \h. Only our own newlines are ASS control sequences.
    let text = text
        .replace('\0', "")
        .replace('\\', "\\\u{2060}")
        .replace('{', r"\{")
        .lines()
        .collect::<Vec<_>>()
        .join(r"\N");
    format!(r"{{\fs{size}\1c&H{}&}}{text}", bgr(color))
}

#[derive(Default)]
pub(super) struct Captions {
    source: Option<(String, u64, usize)>,
    committed: Vec<Cue>,
    preview: Vec<Cue>,
    width: u32,
    revision: u64,
    shown: Option<(Cue, Settings)>,
    failed: bool,
}

impl Captions {
    pub fn update(
        &mut self,
        app: &AppHandle,
        player: &Player,
        state: &Playback,
        refresh: bool,
        resize: bool,
    ) {
        // A corrupt subtitle cache or a VO without OSD must not tear down playback.
        let result = if refresh {
            self.refresh(app, state)
        } else {
            Ok(())
        };
        if result.is_err() {
            self.clear();
        }
        let rendered = self.render(player, state, resize);
        if let Err(err) = result.and(rendered) {
            if !self.failed {
                tracing::warn!(error=%err, "Video subtitles unavailable");
            }
            self.failed = true;
        } else if refresh {
            self.failed = false;
        }
    }

    fn clear(&mut self) {
        self.source = None;
        self.committed.clear();
        self.preview.clear();
    }

    fn refresh(&mut self, app: &AppHandle, state: &Playback) -> AppResult<()> {
        let Some(id) = state
            .subtitle_job_id
            .as_deref()
            .filter(|_| state.subtitles.mode != DisplayMode::Off)
        else {
            self.clear();
            return Ok(());
        };
        let service = app.state::<Service>();
        let count = {
            let q = lock(&service.queue)?;
            let job = q
                .jobs
                .iter()
                .find(|j| j.id == id && state.matches(j))
                .ok_or_else(|| invalid("No matching subtitle job"))?;
            if self.revision != job.subtitle_revision
                || self.source.as_ref().is_none_or(|(key, _, _)| key != id)
            {
                self.preview.clone_from(&job.preview);
                self.revision = job.subtitle_revision;
            }
            job.committed_count
        };
        let block = state.position_ms / BLOCK;
        if !matches!(&self.source, Some((key, n, c)) if key == id && *n == block && *c == count) {
            // Include the next block in case the clock crosses its boundary between refreshes.
            self.committed = store::lines(
                &app.state::<AppState>().db,
                id,
                block * BLOCK,
                (block + 2) * BLOCK,
            )?;
            self.source = Some((id.to_owned(), block, count));
        }
        Ok(())
    }

    fn render(&mut self, player: &Player, state: &Playback, resize: bool) -> AppResult<()> {
        let width = if resize || self.width == 0 {
            let w = player.number(c"osd-width").unwrap_or_default();
            let h = player.number(c"osd-height").unwrap_or_default();
            if h > 0. && w > 0. {
                (720. * w / h).round() as u32
            } else {
                1280
            }
        } else {
            self.width
        };
        let cue = self
            .committed
            .iter()
            .chain(&self.preview)
            .find(|c| c.start_ms <= state.position_ms && state.position_ms < c.end_ms);
        let old = self.shown.as_ref().map(|(cue, settings)| (cue, settings));
        if width != self.width || old != cue.map(|c| (c, &state.subtitles)) {
            if let Some(ass) = cue.and_then(|c| state.subtitles.ass(c, width)) {
                player.cmd(&[
                    "osd-overlay",
                    "1",
                    "ass-events",
                    &ass,
                    &width.to_string(),
                    "720",
                ])?;
            } else if self.shown.is_some() {
                player.cmd(&["osd-overlay", "1", "none", ""])?;
            }
            self.shown = cue.map(|c| (c.clone(), state.subtitles.clone()));
            self.width = width;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_do_not_substitute_untranslated_text_or_execute_cue_tags() {
        let mut cue = Cue {
            id: "1".into(),
            start_ms: 0,
            end_ms: 1000,
            text: "朝{\\b0}\\N\n駅".into(),
            translation: Some("车站".into()),
        };
        let mut settings = Settings::default();
        let data = settings.ass(&cue, 1280).unwrap();
        assert!(data.contains(r"\pos(640,680)") && data.contains("车站"));
        assert!(!data.contains(r"{\b0}") && data.contains(r"\N駅"));
        settings.mode = DisplayMode::Off;
        assert!(settings.ass(&cue, 1280).is_none());
        settings.mode = DisplayMode::OriginalOnly;
        assert!(!settings.ass(&cue, 1280).unwrap().contains("车站"));
        settings.mode = DisplayMode::TranslatedOnly;
        assert!(!settings.ass(&cue, 1280).unwrap().contains("朝"));
        cue.translation = None;
        assert!(settings.ass(&cue, 1280).is_none());
        settings.style.font_family = "name}bad".into();
        assert!(settings.validate().is_err());
    }
}
