//! Lightweight system-following localization (English, Simplified Chinese,
//! Traditional Chinese, Japanese, Korean; defaults to English for all others).

use std::sync::atomic::{AtomicU8, Ordering};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Language {
    #[default]
    En = 0,
    ZhHans = 1,
    ZhHant = 2,
    Ja = 3,
    Ko = 4,
}

static ACTIVE_LANGUAGE: AtomicU8 = AtomicU8::new(Language::En as u8);

impl Language {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::ZhHans,
            2 => Self::ZhHant,
            3 => Self::Ja,
            4 => Self::Ko,
            _ => Self::En,
        }
    }

    /// Map a Win32 LANGID (from `GetUserDefaultUILanguage`) to a supported language.
    pub(crate) fn from_lang_id(lang_id: u16) -> Self {
        let primary = lang_id & 0x03ff;
        let sub = lang_id >> 10;
        match primary {
            0x04 => match sub {
                // Taiwan (0x01), Hong Kong (0x03), Macao (0x05), zh-Hant neutral (0x1f).
                0x01 | 0x03 | 0x05 | 0x1f => Self::ZhHant,
                _ => Self::ZhHans,
            },
            0x11 => Self::Ja,
            0x12 => Self::Ko,
            _ => Self::En,
        }
    }
}

pub(crate) fn detect_system_language() -> Language {
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    Language::from_lang_id(lang_id)
}

pub(crate) fn initialize() -> Language {
    let lang = detect_system_language();
    ACTIVE_LANGUAGE.store(lang as u8, Ordering::Relaxed);
    lang
}

pub(crate) fn sync_system_language() -> bool {
    let next = detect_system_language();
    let prev = ACTIVE_LANGUAGE.swap(next as u8, Ordering::Relaxed);
    prev != next as u8
}

pub(crate) fn current() -> Language {
    Language::from_u8(ACTIVE_LANGUAGE.load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) struct LanguageGuard(u8);

#[cfg(test)]
impl LanguageGuard {
    pub(crate) fn set(lang: Language) -> Self {
        Self(ACTIVE_LANGUAGE.swap(lang as u8, Ordering::Relaxed))
    }
}

#[cfg(test)]
impl Drop for LanguageGuard {
    fn drop(&mut self) {
        ACTIVE_LANGUAGE.store(self.0, Ordering::Relaxed);
    }
}

macro_rules! tr {
    ($en:expr, $hans:expr, $hant:expr, $ja:expr, $ko:expr) => {
        match current() {
            Language::En => $en,
            Language::ZhHans => $hans,
            Language::ZhHant => $hant,
            Language::Ja => $ja,
            Language::Ko => $ko,
        }
    };
}

// --- Toolbar tooltips ---

pub(crate) fn tool_select() -> &'static str {
    tr!("Select · V", "选择 · V", "選取 · V", "選択 · V", "선택 · V")
}
pub(crate) fn tool_rectangle() -> &'static str {
    tr!(
        "Rectangle · R",
        "矩形 · R",
        "矩形 · R",
        "四角形 · R",
        "사각형 · R"
    )
}
pub(crate) fn tool_arrow() -> &'static str {
    tr!(
        "Arrow · A",
        "箭头 · A",
        "箭頭 · A",
        "矢印 · A",
        "화살표 · A"
    )
}
pub(crate) fn tool_pen() -> &'static str {
    tr!("Pen · P", "画笔 · P", "畫筆 · P", "ペン · P", "펜 · P")
}
pub(crate) fn tool_text() -> &'static str {
    tr!(
        "Text · T",
        "文字 · T",
        "文字 · T",
        "テキスト · T",
        "텍스트 · T"
    )
}
pub(crate) fn tool_redact() -> &'static str {
    tr!(
        "Redact · M",
        "打码 · M",
        "遮蔽 · M",
        "マスク · M",
        "가리기 · M"
    )
}
pub(crate) fn tool_undo() -> &'static str {
    tr!(
        "Undo · Ctrl+Z",
        "撤销 · Ctrl+Z",
        "復原 · Ctrl+Z",
        "元に戻す · Ctrl+Z",
        "실행 취소 · Ctrl+Z"
    )
}
pub(crate) fn tool_ocr() -> &'static str {
    tr!(
        "Extract Text · O",
        "提取文字 · O",
        "擷取文字 · O",
        "テキスト抽出 · O",
        "텍스트 추출 · O"
    )
}
pub(crate) fn tool_ocr_back() -> &'static str {
    tr!(
        "Back to Capture · O / Esc",
        "返回截图 · O / Esc",
        "返回截圖 · O / Esc",
        "キャプチャに戻る · O / Esc",
        "캡처로 돌아가기 · O / Esc"
    )
}
pub(crate) fn tool_copy() -> &'static str {
    tr!(
        "Copy Screenshot · Enter",
        "复制截图 · Enter",
        "複製截圖 · Enter",
        "画像をコピー · Enter",
        "스크린샷 복사 · Enter"
    )
}
pub(crate) fn tool_copy_plain() -> &'static str {
    tr!(
        "Copy Screenshot",
        "复制截图",
        "複製截圖",
        "画像をコピー",
        "스크린샷 복사"
    )
}
pub(crate) fn tool_pin() -> &'static str {
    tr!("Pin", "贴图", "貼圖", "ピン留め", "화면 고정")
}
pub(crate) fn tool_save() -> &'static str {
    tr!(
        "Save · Ctrl+S",
        "保存 · Ctrl+S",
        "儲存 · Ctrl+S",
        "保存 · Ctrl+S",
        "저장 · Ctrl+S"
    )
}
pub(crate) fn tool_cancel() -> &'static str {
    tr!(
        "Cancel · Esc",
        "取消 · Esc",
        "取消 · Esc",
        "キャンセル · Esc",
        "취소 · Esc"
    )
}
pub(crate) fn tool_cancel_plain() -> &'static str {
    tr!("Cancel", "取消", "取消", "キャンセル", "취소")
}
pub(crate) fn color_name(index: usize) -> &'static str {
    match index {
        0 => tr!("Red", "红色", "紅色", "赤", "빨강"),
        1 => tr!("Yellow", "黄色", "黃色", "黄", "노랑"),
        2 => tr!("Blue", "蓝色", "藍色", "青", "파랑"),
        3 => tr!("Green", "绿色", "綠色", "緑", "초록"),
        _ => tr!("White", "白色", "白色", "白", "흰색"),
    }
}
pub(crate) fn weight_name(index: usize) -> &'static str {
    match index {
        0 => tr!(
            "Thin · Small",
            "细 · 小字",
            "細 · 小字",
            "細 · 小",
            "얇게 · 작게"
        ),
        1 => tr!("Medium", "中 · 中字", "中 · 中字", "中 · 中", "보통"),
        _ => tr!(
            "Thick · Large",
            "粗 · 大字",
            "粗 · 大字",
            "太 · 大",
            "굵게 · 크게"
        ),
    }
}
pub(crate) fn tool_clear() -> &'static str {
    tr!(
        "Clear Marks",
        "清空标记",
        "清除標記",
        "すべて消去",
        "표시 모두 지우기"
    )
}
pub(crate) fn picker_copy_hint() -> &'static str {
    tr!("Copy", "复制", "複製", "コピー", "복사")
}
pub(crate) fn picker_copy_retry() -> &'static str {
    tr!("Retry", "重试", "重試", "再試行", "재시도")
}

// --- OCR row & status ---

pub(crate) fn ocr_select_all_btn() -> &'static str {
    tr!("All", "全选", "全選", "全選択", "전체")
}
pub(crate) fn ocr_select_all_tip() -> &'static str {
    tr!(
        "Select All Text · Ctrl+A",
        "全选文字 · Ctrl+A",
        "全選文字 · Ctrl+A",
        "すべて選択 · Ctrl+A",
        "텍스트 전체 선택 · Ctrl+A"
    )
}
pub(crate) fn ocr_copy_selected_btn() -> &'static str {
    tr!(
        "Copy Text",
        "复制选中",
        "複製選取",
        "選択コピー",
        "선택 복사"
    )
}
pub(crate) fn ocr_copy_all_btn() -> &'static str {
    tr!(
        "Copy All",
        "复制全文",
        "複製全文",
        "全文コピー",
        "전체 복사"
    )
}
pub(crate) fn ocr_copy_tip_default() -> &'static str {
    tr!(
        "Copy Text · Ctrl+C",
        "复制文字 · Ctrl+C",
        "複製文字 · Ctrl+C",
        "テキストをコピー · Ctrl+C",
        "텍스트 복사 · Ctrl+C"
    )
}
pub(crate) fn ocr_copy_selected_tip() -> &'static str {
    tr!(
        "Copy Selected Text · Ctrl+C",
        "复制选中文字 · Ctrl+C",
        "複製選取文字 · Ctrl+C",
        "選択テキストをコピー · Ctrl+C",
        "선택한 텍스트 복사 · Ctrl+C"
    )
}
pub(crate) fn ocr_copy_all_tip() -> &'static str {
    tr!(
        "Copy All Text · Ctrl+C",
        "复制全部识别文字 · Ctrl+C",
        "複製全部辨識文字 · Ctrl+C",
        "すべてコピー · Ctrl+C",
        "전체 텍스트 복사 · Ctrl+C"
    )
}
pub(crate) fn ocr_recognizing() -> &'static str {
    tr!(
        "Recognizing text…",
        "正在识别文字…",
        "正在辨識文字…",
        "テキスト認識中…",
        "텍스트 인식 중…"
    )
}
pub(crate) fn ocr_no_text() -> &'static str {
    tr!(
        "No text found",
        "未识别到文字",
        "未辨識到文字",
        "テキストが見つかりません",
        "인식된 텍스트 없음"
    )
}
pub(crate) fn ocr_selected_count(count: usize) -> String {
    match current() {
        Language::En => format!("{count} selected · Ctrl+C"),
        Language::ZhHans => format!("已选 {count} 字 · Ctrl+C"),
        Language::ZhHant => format!("已選 {count} 字 · Ctrl+C"),
        Language::Ja => format!("{count} 文字選択 · Ctrl+C"),
        Language::Ko => format!("{count}자 선택 · Ctrl+C"),
    }
}
pub(crate) fn ocr_lines_ready(lines: usize) -> String {
    match current() {
        Language::En => {
            if lines == 1 {
                "1 line · Drag or copy".into()
            } else {
                format!("{lines} lines · Drag or copy")
            }
        }
        Language::ZhHans => format!("共 {lines} 行 · 拖选或直接复制"),
        Language::ZhHant => format!("共 {lines} 行 · 拖選或直接複製"),
        Language::Ja => format!("{lines} 行 · ドラッグまたはコピー"),
        Language::Ko => format!("{lines}줄 · 드래그 또는 복사"),
    }
}
pub(crate) fn ocr_worker_stopped() -> &'static str {
    tr!(
        "OCR service stopped. Please restart gooosnip.",
        "识别服务已停止，请重启软件",
        "辨識服務已停止，請重新啟動軟體",
        "OCR サービスが停止しました。再起動してください。",
        "OCR 서비스가 중지되었습니다. 앱을 다시 시작하세요."
    )
}
pub(crate) fn ocr_size_mismatch() -> &'static str {
    tr!(
        "OCR region size mismatch",
        "识别区域尺寸不匹配",
        "辨識區域尺寸不符",
        "認識領域のサイズが一致しません",
        "인식 영역 크기가 일치하지 않습니다"
    )
}
pub(crate) fn ocr_failed(detail: &str) -> String {
    match current() {
        Language::En => format!("OCR failed: {detail}"),
        Language::ZhHans => format!("识别失败：{detail}"),
        Language::ZhHant => format!("辨識失敗：{detail}"),
        Language::Ja => format!("認識失敗：{detail}"),
        Language::Ko => format!("인식 실패: {detail}"),
    }
}
pub(crate) fn ocr_clipboard_busy() -> &'static str {
    tr!(
        "Clipboard busy, please try again",
        "剪贴板暂时不可用，请重试",
        "剪貼簿暫時無法使用，請重試",
        "クリップボードが使用中です。再試行してください",
        "클립보드를 사용할 수 없습니다. 다시 시도하세요"
    )
}
pub(crate) fn ocr_canceled() -> &'static str {
    tr!(
        "Task canceled",
        "任务已取消",
        "工作已取消",
        "キャンセルされました",
        "작업이 취소되었습니다"
    )
}
pub(crate) fn ocr_queue_stopped() -> &'static str {
    tr!(
        "OCR service is stopped.",
        "识别服务已停止。",
        "辨識服務已停止。",
        "OCR サービスは停止しています。",
        "OCR 서비스가 중지되었습니다."
    )
}
pub(crate) fn ocr_queue_busy() -> &'static str {
    tr!(
        "Another capture is being recognized, please wait.",
        "已有截图正在识别，请稍后再试。",
        "已有截圖正在辨識，請稍後再試。",
        "別の画像を認識中です。少しお待ちください。",
        "다른 캡처를 인식 중입니다. 잠시 후 다시 시도하세요."
    )
}

// --- Tray menu & tooltips ---

pub(crate) fn tray_tip_ready(shortcut: impl std::fmt::Display) -> String {
    match current() {
        Language::En => format!("gooosnip · Click or press {shortcut} to capture"),
        Language::ZhHans => format!("gooosnip · 左键或 {shortcut} 截图"),
        Language::ZhHant => format!("gooosnip · 左鍵或 {shortcut} 截圖"),
        Language::Ja => format!("gooosnip · クリックまたは {shortcut} でキャプチャ"),
        Language::Ko => format!("gooosnip · 클릭 또는 {shortcut}로 캡처"),
    }
}
pub(crate) fn tray_tip_occupied(shortcut: impl std::fmt::Display) -> String {
    match current() {
        Language::En => format!("gooosnip · {shortcut} in use, click tray icon to capture"),
        Language::ZhHans => format!("gooosnip · {shortcut} 被占用，左键可截图"),
        Language::ZhHant => format!("gooosnip · {shortcut} 已被佔用，左鍵可截圖"),
        Language::Ja => format!("gooosnip · {shortcut} は使用中（クリックでキャプチャ）"),
        Language::Ko => format!("gooosnip · {shortcut} 사용 중, 아이콘 클릭으로 캡처"),
    }
}
pub(crate) fn tray_menu_hotkey(shortcut: impl std::fmt::Display, available: bool) -> String {
    match (current(), available) {
        (Language::En, true) => format!("Shortcut Settings…\t{shortcut}"),
        (Language::En, false) => format!("Shortcut Settings…\t{shortcut} (In Use)"),
        (Language::ZhHans, true) => format!("设置快捷键…\t{shortcut}"),
        (Language::ZhHans, false) => format!("设置快捷键…\t{shortcut}（被占用）"),
        (Language::ZhHant, true) => format!("設定快速鍵…\t{shortcut}"),
        (Language::ZhHant, false) => format!("設定快速鍵…\t{shortcut}（已佔用）"),
        (Language::Ja, true) => format!("ショートカット設定…\t{shortcut}"),
        (Language::Ja, false) => format!("ショートカット設定…\t{shortcut}（使用中）"),
        (Language::Ko, true) => format!("단축키 설정…\t{shortcut}"),
        (Language::Ko, false) => format!("단축키 설정…\t{shortcut} (사용 중)"),
    }
}
pub(crate) fn tray_menu_startup() -> &'static str {
    tr!(
        "Launch at Startup",
        "开机启动",
        "開機自動啟動",
        "スタートアップ起動",
        "시작 시 자동 실행"
    )
}
pub(crate) fn tray_menu_exit() -> &'static str {
    tr!("Exit", "退出", "結束", "終了", "종료")
}

// --- Pin & Save dialogs ---

pub(crate) fn pin_window_title() -> &'static str {
    tr!(
        "Pin · gooosnip",
        "贴图 · gooosnip",
        "貼圖 · gooosnip",
        "ピン留め · gooosnip",
        "화면 고정 · gooosnip"
    )
}
pub(crate) fn save_default_filename() -> &'static str {
    tr!(
        "Screenshot.png",
        "截图.png",
        "截圖.png",
        "スクリーンショット.png",
        "스크린샷.png"
    )
}
pub(crate) fn save_filter_label() -> &'static str {
    tr!(
        "PNG Image (*.png)",
        "PNG 图像 (*.png)",
        "PNG 影像 (*.png)",
        "PNG 画像 (*.png)",
        "PNG 이미지 (*.png)"
    )
}
pub(crate) fn save_dialog_title() -> &'static str {
    tr!(
        "Save Screenshot",
        "保存截图",
        "儲存截圖",
        "スクリーンショットを保存",
        "스크린샷 저장"
    )
}

// --- Hotkey validation & settings dialog ---

pub(crate) fn hotkey_need_modifier() -> &'static str {
    tr!(
        "Use a shortcut with Ctrl or Alt, e.g. Ctrl+Shift+A.",
        "请使用包含 Ctrl 或 Alt 的组合键，例如 Ctrl+Shift+A。",
        "請使用包含 Ctrl 或 Alt 的快速鍵，例如 Ctrl+Shift+A。",
        "Ctrl または Alt を含む組み合わせを指定してください（例：Ctrl+Shift+A）。",
        "Ctrl 또는 Alt가 포함된 단축키를 입력하세요(예: Ctrl+Shift+A)."
    )
}
pub(crate) fn hotkey_occupied() -> &'static str {
    tr!(
        "This shortcut is already in use. Choose another.",
        "此快捷键已被其他程序占用，请换一个组合。",
        "此快速鍵已被其他程式佔用，請換一組。",
        "このショートカットは他のアプリで使用中です。",
        "이 단축키는 다른 프로그램에서 사용 중입니다."
    )
}
pub(crate) fn hotkey_save_failed(error: impl std::fmt::Display) -> String {
    match current() {
        Language::En => format!("Failed to save shortcut: {error}"),
        Language::ZhHans => format!("无法保存快捷键：{error}"),
        Language::ZhHant => format!("無法儲存快速鍵：{error}"),
        Language::Ja => format!("ショートカットを保存できません：{error}"),
        Language::Ko => format!("단축키를 저장할 수 없습니다: {error}"),
    }
}
pub(crate) fn hotkey_window_title() -> &'static str {
    tr!(
        "Shortcut Settings · gooosnip",
        "设置快捷键 · gooosnip",
        "設定快速鍵 · gooosnip",
        "ショートカット設定 · gooosnip",
        "단축키 설정 · gooosnip"
    )
}
pub(crate) fn hotkey_heading() -> &'static str {
    tr!(
        "Capture Shortcut",
        "截图快捷键",
        "截圖快速鍵",
        "キャプチャショートカット",
        "캡처 단축키"
    )
}
pub(crate) fn hotkey_subtitle() -> &'static str {
    tr!(
        "Press a new key combination (supports Ctrl / Alt / Shift)",
        "直接按下新的组合键录制，支持 Ctrl / Alt / Shift",
        "直接按下新的組合鍵錄製，支援 Ctrl / Alt / Shift",
        "新しいキーの組み合わせを押してください（Ctrl / Alt / Shift 対応）",
        "새 단축키 조합을 누르세요 (Ctrl / Alt / Shift 지원)"
    )
}
pub(crate) fn hotkey_hint_default() -> &'static str {
    tr!(
        "Requires Ctrl or Alt · Esc to cancel · Enter to save",
        "至少包含 Ctrl 或 Alt · Esc 取消 · Enter 保存",
        "至少包含 Ctrl 或 Alt · Esc 取消 · Enter 儲存",
        "Ctrl または Alt が必須 · Esc でキャンセル · Enter で保存",
        "Ctrl 또는 Alt 필수 · Esc 취소 · Enter 저장"
    )
}
pub(crate) fn hotkey_hint_ready() -> &'static str {
    tr!(
        "Press Enter or click Save to apply immediately",
        "按 Enter 或点击保存立即生效，并在下次启动时恢复",
        "按 Enter 或點擊儲存立即生效，並在下次啟動時恢復",
        "Enter または保存を押すとすぐに反映されます",
        "Enter 또는 저장을 누르면 즉시 적용됩니다"
    )
}
pub(crate) fn hotkey_hint_reset() -> &'static str {
    tr!(
        "Default Alt+F1 filled in — click Save to apply",
        "已预填默认快捷键 Alt+F1，点击保存后生效",
        "已預填預設快速鍵 Alt+F1，點擊儲存後生效",
        "既定の Alt+F1 を入力しました。保存で反映されます",
        "기본 단축키 Alt+F1이 입력되었습니다. 저장을 눌러 적용하세요"
    )
}
pub(crate) fn hotkey_press_prompt() -> &'static str {
    tr!(
        "Press a new shortcut",
        "请按下新的组合键",
        "請按下新的組合鍵",
        "新しいショートカットを押してください",
        "새 단축키를 누르세요"
    )
}
pub(crate) fn hotkey_btn_reset() -> &'static str {
    tr!("Reset", "恢复默认", "恢復預設", "初期値", "기본값")
}
pub(crate) fn hotkey_btn_cancel() -> &'static str {
    tr!("Cancel", "取消", "取消", "キャンセル", "취소")
}
pub(crate) fn hotkey_btn_save() -> &'static str {
    tr!("Save", "保存", "儲存", "保存", "저장")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_windows_lang_ids_to_five_languages_with_english_fallback() {
        assert_eq!(Language::from_lang_id(0x0804), Language::ZhHans); // zh-CN
        assert_eq!(Language::from_lang_id(0x1004), Language::ZhHans); // zh-SG
        assert_eq!(Language::from_lang_id(0x0004), Language::ZhHans); // zh-Hans
        assert_eq!(Language::from_lang_id(0x0404), Language::ZhHant); // zh-TW
        assert_eq!(Language::from_lang_id(0x0c04), Language::ZhHant); // zh-HK
        assert_eq!(Language::from_lang_id(0x1404), Language::ZhHant); // zh-MO
        assert_eq!(Language::from_lang_id(0x7c04), Language::ZhHant); // zh-Hant
        assert_eq!(Language::from_lang_id(0x0411), Language::Ja); // ja-JP
        assert_eq!(Language::from_lang_id(0x0412), Language::Ko); // ko-KR
        assert_eq!(Language::from_lang_id(0x0409), Language::En); // en-US
        assert_eq!(Language::from_lang_id(0x0407), Language::En); // de-DE -> En
        assert_eq!(Language::from_lang_id(0x040c), Language::En); // fr-FR -> En
    }

    #[test]
    fn guard_switches_and_restores_active_language() {
        let initial = current();
        {
            let _g = LanguageGuard::set(Language::Ja);
            assert_eq!(current(), Language::Ja);
            assert_eq!(tool_pin(), "ピン留め");
        }
        assert_eq!(current(), initial);
    }
}
