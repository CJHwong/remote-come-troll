// Interface language for the phone shell. The key is the English text, so a
// missing translation falls back to English. The web console has its own catalog.
import 'dart:ui';

class L10n {
  static String _language = 'en';

  static String get language => _language;

  static Locale get locale =>
      _language == 'zh-TW' ? const Locale('zh', 'TW') : const Locale('en');

  static void configure(Locale device) {
    _language = matches(device) ? 'zh-TW' : 'en';
  }

  static bool matches(Locale locale) {
    if (locale.languageCode != 'zh') return false;
    if (locale.scriptCode == 'Hant') return true;
    return const {'TW', 'HK', 'MO'}.contains(locale.countryCode);
  }

  static String t(String key, [Map<String, String>? vars]) {
    var text = _language == 'zh-TW' ? (_catalog[key] ?? key) : key;
    if (vars != null) {
      for (final entry in vars.entries) {
        text = text.replaceAll('{${entry.key}}', entry.value);
      }
    }
    return text;
  }

  static const Map<String, String> _catalog = {
    "1 needs you": "1 項需要你",
    "A message from another agent waits for you": "其他代理程式有訊息等你處理",
    "Asks for permission": "要求權限",
    "CHECK": "檢查",
    "Cancel": "取消",
    "Connect to your lair": "連線到你的巢穴",
    "Connected": "已連線",
    "Connecting": "連線中",
    "Connecting to your lair": "正在連線到你的巢穴",
    "Connection": "連線",
    "Connection cancelled.": "連線已取消。",
    "Connection options": "連線選項",
    "Connection unavailable": "無法連線",
    "Could not connect with this pairing.": "無法使用此配對連線。",
    "Could not derive the device public key.": "無法產生裝置公開金鑰。",
    "Could not load the page.": "無法載入頁面。",
    "Could not open the page.": "無法開啟頁面。",
    "Could not pair with this computer.": "無法與此電腦配對。",
    "Could not reach the computer.": "無法連線到電腦。",
    "Could not read the saved connections.": "無法讀取已儲存的連線。",
    "Enter a valid pairing link for this app.": "請輸入此應用程式的有效配對連結。",
    "Failed": "失敗",
    "Finished": "已完成",
    "Has a question": "有問題",
    "Keep both": "兩個都保留",
    "No alerts": "沒有通知",
    "No answer arrived from the computer.": "電腦沒有傳回回應。",
    "Not connected": "未連線",
    "Nothing is running": "沒有執行中的項目",
    "ON THE COMPUTER": "在電腦上",
    "Open Connect in the menu bar.": "開啟選單列中的「連線」。",
    "Open Connect on the computer and scan its code again.":
        "在電腦開啟「連線」，然後再次掃描其配對碼。",
    "Open the app to connect again.": "開啟應用程式以重新連線。",
    "Open {label}": "開啟 {label}",
    "Pair this phone again.": "請重新配對此手機。",
    "Paste a pairing link": "貼上配對連結",
    "Paste pairing link": "貼上配對連結",
    "Point the camera at the QR code in the Connect panel.":
        "將相機對準「連線」面板中的 QR 碼。",
    "Reconnect": "重新連線",
    "Reconnecting": "重新連線中",
    "Remote Come Troll": "遠端來戳",
    "Remote access is on.": "遠端存取已開啟。",
    "Remove this computer": "移除此電腦",
    "Remove {label}": "移除 {label}",
    "Replace": "取代",
    "Replace the old entry?": "要取代舊項目嗎？",
    "Restart the connection": "重新啟動連線",
    "Retry": "重試",
    "Return to {label}": "返回 {label}",
    "Scan a new code": "掃描新配對碼",
    "Scan a pairing code to connect again.": "請掃描配對碼以重新連線。",
    "Scan the code with this phone.": "用手機掃描配對碼。",
    "Scan the pairing code": "掃描配對碼",
    "Scan the pairing code shown in the Connect panel on your computer.":
        "掃描電腦「連線」面板顯示的配對碼。",
    "Show options": "顯示選項",
    "Switch to {label}": "切換至 {label}",
    "Tap Reconnect to sign in again with this phone's token.":
        "點選「重新連線」，使用此手機的權杖再次登入。",
    "That is not a Remote Come Troll pairing code.": "這不是遠端來戳的配對碼。",
    "The Mac is awake.": "Mac 已喚醒。",
    "The computer did not answer through the ticket.": "電腦沒有透過票證回應。",
    "The computer did not answer, so the reply may not have arrived.":
        "電腦沒有回應，因此回覆可能沒有送達。",
    "The computer did not confirm.": "電腦未確認。",
    "The computer did not issue a device token. Scan a new code.":
        "電腦未核發裝置權杖。請掃描新配對碼。",
    "The computer refused the reply.": "電腦拒絕了回覆。",
    "The computer refused this phone. Scan a new code to pair again.":
        "電腦拒絕此手機。請掃描新配對碼重新配對。",
    "The computer removed this phone. Show a new pairing code on the computer and scan it to pair again.":
        "電腦已移除此手機。請在電腦顯示新配對碼，再掃描以重新配對。",
    "The computer stopped answering.": "電腦停止回應。",
    "The connection did not answer.": "連線沒有回應。",
    "The connection ended.": "連線已結束。",
    "The console page is not loaded.": "主控台頁面尚未載入。",
    "The console session ended.": "主控台工作階段已結束。",
    "The first relay connection can take a few seconds.": "第一次中繼連線可能需要幾秒鐘。",
    "The page did not answer.": "頁面沒有回應。",
    "The pairing code was refused or has expired. Show a new pairing code on the computer and scan it.":
        "配對碼遭拒或已過期。請在電腦顯示新配對碼，再掃描。",
    "The phone has a network.": "手機已連上網路。",
    "The pipe library is too old to read a ticket. Update the app.":
        "pipe 程式庫太舊，無法讀取票證。請更新應用程式。",
    "The pipe refused the ticket (code {code}).": "pipe 拒絕票證（代碼 {code}）。",
    "The saved connections are malformed.": "已儲存的連線資料格式錯誤。",
    "The saved ticket did not work.": "已儲存的票證無法使用。",
    "The saved ticket is no longer valid.": "已儲存的票證已失效。",
    "This app and the computer do not match.": "此應用程式與電腦版本不相容。",
    "This computer is no longer saved.": "此電腦已不再儲存。",
    "This pairing code expired. Show a new code on the computer.":
        "此配對碼已過期。請在電腦上顯示新配對碼。",
    "This pairing link is not valid. Scan it again.": "此配對連結無效。請重新掃描。",
    "This phone has no token for this computer. Scan a new code.":
        "此手機沒有這台電腦的權杖。請掃描新配對碼。",
    "This phone has no working token for this computer. Scan a new pairing code.":
        "此手機沒有這台電腦的有效權杖。請掃描新配對碼。",
    "This phone is no longer authorized.": "此手機已不再獲授權。",
    "This phone is not connected to the computer.": "此手機尚未連線到電腦。",
    "Torch": "手電筒",
    "Try again": "再試一次",
    "Trying again. Alerts will wait.": "正在重試。通知會等待。",
    "Turn on remote access.": "開啟遠端存取。",
    "Update Remote Come Troll on the computer to get them.":
        "請更新電腦上的遠端來戳以取得通知。",
    "Update the app or the computer so both use the same version.":
        "請更新應用程式或電腦，讓兩者使用相同版本。",
    "Use link": "使用連結",
    "Your reply to {title} was not confirmed. It is in the message box of that session.":
        "你給 {title} 的回覆未確認送達。內容已放入該工作階段的訊息框。",
    "computer {short}": "電腦 {short}",
    "failed": "失敗",
    "finished": "已完成",
    "needs you": "需要你",
    "through the relay": "透過中繼",
    "working": "執行中",
    "working since {time}": "自 {time} 起執行中",
    "{count} failed": "{count} 項失敗",
    "{count} finished": "{count} 項已完成",
    "{count} need you": "{count} 項需要你",
    "{count} working": "{count} 項執行中",
    "{detail} Your connection to {label} is unchanged.":
        "{detail} 你與 {label} 的連線未變更。",
    "{label} has the same name. After Rotate address on the computer, the old entry no longer connects.":
        "{label} 的名稱相同。電腦輪換位址後，舊項目就無法再連線。",
    "{title}: {state}": "{title}：{state}",
  };
}
