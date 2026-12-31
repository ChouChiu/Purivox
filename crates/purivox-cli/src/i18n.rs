use clap::ValueEnum;
use purivox_dsp::error::PurivoxError;
use purivox_dsp::shared::ProgressEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum Lang {
    #[default]
    #[value(name = "zh_cn")]
    ZhCn,
    #[value(name = "zh_tw")]
    ZhTw,
    #[value(name = "en_us")]
    EnUs,
    #[value(name = "ja_jp")]
    JaJp,
    #[value(name = "ko_kr")]
    KoKr,
}

pub fn format_progress(lang: Lang, ev: &ProgressEvent) -> String {
    let template = match (lang, ev.key.as_str()) {
        // zh_cn
        (Lang::ZhCn, "loading_stage") => "正在加载现场录音…",
        (Lang::ZhCn, "loading_source") => "正在加载音源…",
        (Lang::ZhCn, "resampling") => "正在统一采样率…",
        (Lang::ZhCn, "aligning") => "正在对齐时间轴…",
        (Lang::ZhCn, "align_fail") => "对齐失败，使用原始时间轴",
        (Lang::ZhCn, "processing") => "正在消除背景参考…",
        (Lang::ZhCn, "analyzing_output") => "正在分析输出电平…",
        (Lang::ZhCn, "saving") => "正在写入音频文件…",
        (Lang::ZhCn, "done_status") => "完成：{path}",
        (Lang::ZhCn, "stage_loading") => "正在读取现场录音…",
        (Lang::ZhCn, "stage_fingerprinting") => "正在提取声学特征…",
        (Lang::ZhCn, "stage_matching_source") => "正在匹配音源 ({current}/{total})：{name}",
        (Lang::ZhCn, "stage_analysis_done") => "匹配完成，共找到 {count} 个片段",
        (Lang::ZhCn, "stage_render_loading") => "正在加载分段渲染缓冲…",
        (Lang::ZhCn, "stage_render_clip") => "正在渲染片段 ({current}/{total})：{name}",
        (Lang::ZhCn, "stage_whole_recording") => "单曲等长录音，切换整轨消除…",
        (Lang::ZhCn, "stage_match_fallback") => "未匹配到片段，回退至整轨消除…",
        (Lang::ZhCn, "download_resolving") => "正在解析链接…",
        (Lang::ZhCn, "download_progress") => "正在下载：{name}",
        (Lang::ZhCn, "download_saved") => "已保存：{name}",

        // zh_tw (authentic Taiwanese terminology)
        (Lang::ZhTw, "loading_stage") => "正在載入現場錄音…",
        (Lang::ZhTw, "loading_source") => "正在載入音源…",
        (Lang::ZhTw, "resampling") => "正在統一取樣率…",
        (Lang::ZhTw, "aligning") => "正在對齊時間軸…",
        (Lang::ZhTw, "align_fail") => "對齊失敗，沿用原始時間軸",
        (Lang::ZhTw, "processing") => "正在消除背景參考…",
        (Lang::ZhTw, "analyzing_output") => "正在分析輸出電平…",
        (Lang::ZhTw, "saving") => "正在寫入音訊檔案…",
        (Lang::ZhTw, "done_status") => "完成：{path}",
        (Lang::ZhTw, "stage_loading") => "正在讀取現場錄音…",
        (Lang::ZhTw, "stage_fingerprinting") => "正在擷取聲學特徵…",
        (Lang::ZhTw, "stage_matching_source") => "正在辨識音源 ({current}/{total})：{name}",
        (Lang::ZhTw, "stage_analysis_done") => "辨識完成，共找到 {count} 個片段",
        (Lang::ZhTw, "stage_render_loading") => "正在載入分段算繪緩衝…",
        (Lang::ZhTw, "stage_render_clip") => "正在算繪片段 ({current}/{total})：{name}",
        (Lang::ZhTw, "stage_whole_recording") => "單曲等長錄音，切換整軌消除…",
        (Lang::ZhTw, "stage_match_fallback") => "未辨識到片段，回退至整軌消除…",
        (Lang::ZhTw, "download_resolving") => "正在解析連結…",
        (Lang::ZhTw, "download_progress") => "正在下載：{name}",
        (Lang::ZhTw, "download_saved") => "已儲存：{name}",

        // ja_jp
        (Lang::JaJp, "loading_stage") => "ステージ録音を読み込み中…",
        (Lang::JaJp, "loading_source") => "音源を読み込み中…",
        (Lang::JaJp, "resampling") => "サンプルレートを変換中…",
        (Lang::JaJp, "aligning") => "タイムラインを同期中…",
        (Lang::JaJp, "align_fail") => "同期に失敗したため元の位置を使用します",
        (Lang::JaJp, "processing") => "リファレンス除去を処理中…",
        (Lang::JaJp, "analyzing_output") => "出力レベルを解析中…",
        (Lang::JaJp, "saving") => "WAV ファイルを保存中…",
        (Lang::JaJp, "done_status") => "完了: {path}",
        (Lang::JaJp, "stage_loading") => "ステージ録音を解析準備中…",
        (Lang::JaJp, "stage_fingerprinting") => "音響特徴量を抽出中…",
        (Lang::JaJp, "stage_matching_source") => "音源を照合中 ({current}/{total}): {name}",
        (Lang::JaJp, "stage_analysis_done") => "照合完了 ({count} クリップ)",
        (Lang::JaJp, "stage_render_loading") => "レンダリング準備中…",
        (Lang::JaJp, "stage_render_clip") => "クリップを処理中 ({current}/{total}): {name}",
        (Lang::JaJp, "stage_whole_recording") => "全編一致のため全体除去モードで処理します…",
        (Lang::JaJp, "stage_match_fallback") => "一致区間なしのため全体除去へフォールバック…",
        (Lang::JaJp, "download_resolving") => "リンクを解析中…",
        (Lang::JaJp, "download_progress") => "ダウンロード中: {name}",
        (Lang::JaJp, "download_saved") => "保存完了: {name}",

        // ko_kr
        (Lang::KoKr, "loading_stage") => "현장 녹음 불러오는 중…",
        (Lang::KoKr, "loading_source") => "음원 불러오는 중…",
        (Lang::KoKr, "resampling") => "샘플레이트 맞추는 중…",
        (Lang::KoKr, "aligning") => "타임라인 정렬 중…",
        (Lang::KoKr, "align_fail") => "정렬 실패, 원본 타임라인 사용",
        (Lang::KoKr, "processing") => "레퍼런스 제거 처리 중…",
        (Lang::KoKr, "analyzing_output") => "출력 레벨 분석 중…",
        (Lang::KoKr, "saving") => "WAV 파일 저장 중…",
        (Lang::KoKr, "done_status") => "완료: {path}",
        (Lang::KoKr, "stage_loading") => "현장 녹음 읽는 중…",
        (Lang::KoKr, "stage_fingerprinting") => "음향 특징 추출 중…",
        (Lang::KoKr, "stage_matching_source") => "음원 매칭 중 ({current}/{total}): {name}",
        (Lang::KoKr, "stage_analysis_done") => "매칭 완료 ({count}개 클립)",
        (Lang::KoKr, "stage_render_loading") => "렌더링 버퍼 준비 중…",
        (Lang::KoKr, "stage_render_clip") => "클립 렌더링 중 ({current}/{total}): {name}",
        (Lang::KoKr, "stage_whole_recording") => "단일 트랙 전체 일치, 전체 제거 모드로 전환…",
        (Lang::KoKr, "stage_match_fallback") => "매칭 실패, 전체 제거 모드로 폴백…",
        (Lang::KoKr, "download_resolving") => "링크 분석 중…",
        (Lang::KoKr, "download_progress") => "다운로드 중: {name}",
        (Lang::KoKr, "download_saved") => "저장됨: {name}",

        // en_us & fallback
        (_, "loading_stage") => "Loading stage recording…",
        (_, "loading_source") => "Loading song source…",
        (_, "resampling") => "Conforming sample rate…",
        (_, "aligning") => "Aligning timeline…",
        (_, "align_fail") => "Alignment failed; using original timeline",
        (_, "processing") => "Cancelling reference backing…",
        (_, "analyzing_output") => "Analyzing output levels…",
        (_, "saving") => "Writing WAV file…",
        (_, "done_status") => "Done: {path}",
        (_, "stage_loading") => "Loading stage proxy…",
        (_, "stage_fingerprinting") => "Extracting acoustic features…",
        (_, "stage_matching_source") => "Matching source ({current}/{total}): {name}",
        (_, "stage_analysis_done") => "Analysis complete ({count} clips)",
        (_, "stage_render_loading") => "Preparing segmented render…",
        (_, "stage_render_clip") => "Rendering clip ({current}/{total}): {name}",
        (_, "stage_whole_recording") => "Single full-length match; cancelling as one take…",
        (_, "stage_match_fallback") => "No clip matched; falling back to whole-file cancel…",
        (_, "download_resolving") => "Resolving link…",
        (_, "download_progress") => "Downloading: {name}",
        (_, "download_saved") => "Saved: {name}",
        (_, other) => other,
    };

    let mut out = template.to_string();
    for (k, v) in &ev.values {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

pub fn format_validation_key(lang: Lang, key: &str) -> Option<&'static str> {
    let msg = match (lang, key) {
        // zh_cn
        (Lang::ZhCn, "warn_no_stage") => "请先选择现场录音文件。",
        (Lang::ZhCn, "warn_no_source") => "请至少添加一个音源文件。",
        (Lang::ZhCn, "warn_no_out") => "请选择输出保存路径。",
        (Lang::ZhCn, "warn_invalid_parameters") => "处理参数无效，请检查后重试。",
        (Lang::ZhCn, "warn_same_inputs") => "现场录音不能同时作为音源。",
        (Lang::ZhCn, "warn_output_conflict") => "输出路径不能覆盖现场录音或音源文件。",

        // zh_tw (authentic Taiwanese terminology)
        (Lang::ZhTw, "warn_no_stage") => "請先選擇現場錄音檔案。",
        (Lang::ZhTw, "warn_no_source") => "請至少新增一個音源檔案。",
        (Lang::ZhTw, "warn_no_out") => "請選擇輸出儲存路徑。",
        (Lang::ZhTw, "warn_invalid_parameters") => "處理參數無效，請檢查後再試。",
        (Lang::ZhTw, "warn_same_inputs") => "現場錄音不能同時作為音源。",
        (Lang::ZhTw, "warn_output_conflict") => "輸出路徑不能覆蓋現場錄音或音源檔案。",

        // ja_jp
        (Lang::JaJp, "warn_no_stage") => "先にステージ録音を選択してください。",
        (Lang::JaJp, "warn_no_source") => "音源ファイルを1つ以上追加してください。",
        (Lang::JaJp, "warn_no_out") => "出力ファイルの保存先を指定してください。",
        (Lang::JaJp, "warn_invalid_parameters") => {
            "処理パラメータが無効です。設定を確認して再試行してください。"
        }
        (Lang::JaJp, "warn_same_inputs") => "ステージ録音と音源に同じファイルは指定できません。",
        (Lang::JaJp, "warn_output_conflict") => {
            "出力パスにステージ録音または音源ファイルを上書きすることはできません。"
        }

        // ko_kr
        (Lang::KoKr, "warn_no_stage") => "먼저 현장 녹음 파일을 선택하세요.",
        (Lang::KoKr, "warn_no_source") => "음원 파일을 하나 이상 추가하세요.",
        (Lang::KoKr, "warn_no_out") => "출력 저장 경로를 선택하세요.",
        (Lang::KoKr, "warn_invalid_parameters") => {
            "처리 매개변수가 올바르지 않습니다. 확인 후 다시 시도하세요."
        }
        (Lang::KoKr, "warn_same_inputs") => "현장 녹음과 음원에 같은 파일을 사용할 수 없습니다.",
        (Lang::KoKr, "warn_output_conflict") => {
            "출력 경로가 현장 녹음이나 음원 파일을 덮어쓸 수 없습니다."
        }

        // en_us & fallback
        (_, "warn_no_stage") => "Choose the stage / live recording first.",
        (_, "warn_no_source") => "Add at least one song source.",
        (_, "warn_no_out") => "Choose where to save the output.",
        (_, "warn_invalid_parameters") => {
            "The processing settings are invalid. Check them and try again."
        }
        (_, "warn_same_inputs") => "The stage / live recording cannot also be a song source.",
        (_, "warn_output_conflict") => {
            "The output must not overwrite the stage / live recording or a song source."
        }
        _ => return None,
    };
    Some(msg)
}

pub fn format_error(lang: Lang, err: &PurivoxError) -> String {
    if let PurivoxError::InvalidArgument(key) = err
        && let Some(translated) = format_validation_key(lang, key)
    {
        return translated.to_string();
    }
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_LANGS: [Lang; 5] = [Lang::ZhCn, Lang::ZhTw, Lang::EnUs, Lang::JaJp, Lang::KoKr];

    const PROGRESS_KEYS: [&str; 20] = [
        "loading_stage",
        "loading_source",
        "resampling",
        "aligning",
        "align_fail",
        "processing",
        "analyzing_output",
        "saving",
        "done_status",
        "stage_loading",
        "stage_fingerprinting",
        "stage_matching_source",
        "stage_analysis_done",
        "stage_render_loading",
        "stage_render_clip",
        "stage_whole_recording",
        "stage_match_fallback",
        "download_resolving",
        "download_progress",
        "download_saved",
    ];

    const VALIDATION_KEYS: [&str; 6] = [
        "warn_no_stage",
        "warn_no_source",
        "warn_no_out",
        "warn_invalid_parameters",
        "warn_same_inputs",
        "warn_output_conflict",
    ];

    #[test]
    fn all_progress_keys_translated_in_all_locales() {
        for lang in ALL_LANGS {
            for key in PROGRESS_KEYS {
                let ev = ProgressEvent::new(50, key)
                    .with_value("path", "/tmp/out.wav")
                    .with_value("current", "1")
                    .with_value("total", "3")
                    .with_value("name", "song.wav")
                    .with_value("count", "2");
                let text = format_progress(lang, &ev);
                assert_ne!(
                    text, key,
                    "progress key {key} was not translated for {lang:?}"
                );
                assert!(
                    !text.contains('{'),
                    "unsubstituted placeholder in {key} for {lang:?}: {text}"
                );
            }
        }
    }

    #[test]
    fn all_validation_keys_translated_in_all_locales() {
        for lang in ALL_LANGS {
            for key in VALIDATION_KEYS {
                let err = PurivoxError::InvalidArgument(key.to_string());
                let text = format_error(lang, &err);
                assert_ne!(
                    text, key,
                    "validation key {key} was not translated for {lang:?}"
                );
                assert!(
                    !text.contains("invalid argument:"),
                    "raw error wrapper leaked for {key} in {lang:?}: {text}"
                );
            }
        }
    }
}
