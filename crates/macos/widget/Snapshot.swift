// The plan usage snapshot the app writes into the App Group folder. The field
// names are the ones the web console reads from /api/usage.
import Foundation

/// Translate a widget string with the appex bundle catalog.
func L(_ key: String) -> String {
  NSLocalizedString(key, bundle: .main, comment: "")
}

struct Snapshot: Decodable {
  /// Milliseconds since the epoch.
  let writtenAt: Int64
  /// After this the app has stopped reading, so the numbers are old.
  let staleAt: Int64
  let machines: [Machine]

  var staleDate: Date { Date(timeIntervalSince1970: Double(staleAt) / 1000) }

  /// The machines that have something to show, in the app's order.
  var shown: [Machine] { machines.filter { !$0.visible.isEmpty || !$0.error.isEmpty } }

  /// The oldest successful read on show. A failed read keeps old numbers, so
  /// the time the file was written would make them look new.
  var readDate: Date? {
    shown.map(\.readAt).filter { $0 > 0 }.min().map { Date(timeIntervalSince1970: Double($0) / 1000) }
  }
}

struct Machine: Decodable, Identifiable {
  let host: String
  let readings: [Reading]
  /// Milliseconds since the epoch of the last successful read. 0 means never.
  let readAt: Int64
  /// Why the last read failed. Empty after a success.
  let error: String
  var id: String { host }

  /// A tool that is not installed has nothing to show.
  var visible: [Reading] { readings.filter { $0.state != "missing" } }
}

struct Reading: Decodable, Identifiable {
  let provider: String
  let state: String
  let windows: [Window]?
  let reason: String?
  var id: String { provider }

  var working: Bool { state == "working" }

  /// Only the limits that cover the whole plan, the 5-hour one first. A plan
  /// that reports no 5-hour limit shows only its weekly one.
  var planWindows: [Window] {
    (windows ?? []).filter { $0.model == nil }.sorted { $0.order < $1.order }
  }

  /// The limit closest to running out at `date`.
  func worstWindow(at date: Date) -> Window? {
    planWindows.max { $0.used(at: date) < $1.used(at: date) }
  }

  var name: String {
    switch provider {
    case "claude": return "Claude"
    case "codex": return "Codex"
    case "ollama": return "Ollama"
    default: return provider
    }
  }
}

struct Window: Decodable, Identifiable {
  let span: String
  let model: String?
  let used_percent: Double
  /// Unix seconds.
  let resets_at: Int64?
  var id: String { span }

  var order: Int { span == "session" ? 0 : 1 }
  var label: String { L(span == "session" ? "5h" : "7d") }
}

/// The same thresholds as the web console: 80% warns, 95% is full.
enum Level {
  case normal, warn, full
  init(_ percent: Double) {
    self = percent >= 95 ? .full : percent >= 80 ? .warn : .normal
  }
}

enum SnapshotFile {
  static let name = "usage.json"

  /// nil when the app has not written one yet or the file is unreadable.
  static func load(from folder: URL?) -> Snapshot? {
    guard let folder, let data = try? Data(contentsOf: folder.appendingPathComponent(name)) else {
      return nil
    }
    return try? JSONDecoder().decode(Snapshot.self, from: data)
  }
}

// Time-aware views of a reading. A timeline entry carries its own date, so a
// countdown moves and a window that passed its reset time shows 0% until the
// app reads again.
extension Window {
  var resetDate: Date? { resets_at.map { Date(timeIntervalSince1970: Double($0)) } }

  func hasReset(at date: Date) -> Bool { resetDate.map { date >= $0 } ?? false }

  func used(at date: Date) -> Double { hasReset(at: date) ? 0 : min(max(used_percent, 0), 100) }

  var name: String { L(span == "session" ? "5-hour" : "7-day") }

  /// "4d 3h", "5h 12m", "12m". Empty when the tool printed no reset time.
  func left(at date: Date) -> String {
    guard let reset = resetDate, !hasReset(at: date) else { return resetDate == nil ? "" : "reset" }
    let minutes = Int(reset.timeIntervalSince(date) / 60)
    if minutes >= 24 * 60 {
      return String(format: L("%dd %dh"), minutes / (24 * 60), minutes % (24 * 60) / 60)
    }
    if minutes >= 60 { return String(format: L("%dh %dm"), minutes / 60, minutes % 60) }
    return String(format: L("%dm"), max(minutes, 1))
  }
}

extension Reading {
  /// The dial shows the weekly limit. A plan with only a 5-hour limit shows that.
  var primary: Window? { planWindows.first { $0.span == "weekly" } ?? planWindows.first }
  /// The 5-hour limit, when the dial already shows the weekly one.
  var secondary: Window? {
    guard let primary, primary.span == "weekly" else { return nil }
    return planWindows.first { $0.span == "session" }
  }
  /// Every future reset time, for the timeline.
  var resetDates: [Date] { planWindows.compactMap(\.resetDate) }
}

/// One tool on one machine, as both faces list it.
struct ToolLine: Identifiable {
  /// Set only when the snapshot shows more than one machine.
  let host: String?
  let reading: Reading
  var id: String { (host ?? "") + "/" + reading.provider }
  var title: String { host.map { "\($0) \(reading.name)" } ?? reading.name }
}

extension Snapshot {
  var lines: [ToolLine] {
    let machines = shown
    return machines.flatMap { machine in
      machine.visible.map { ToolLine(host: machines.count > 1 ? machine.host : nil, reading: $0) }
    }
  }

  /// The first failure on show, with its machine when there are several.
  var problem: String? {
    let machines = shown
    guard let machine = machines.first(where: { !$0.error.isEmpty }) else { return nil }
    return machines.count > 1 ? "\(machine.host): \(machine.error)" : machine.error
  }
}

extension Reading {
  /// The highest share used at `date`, for ranking tools.
  func worst(at date: Date) -> Double { planWindows.map { $0.used(at: date) }.max() ?? 0 }
}
