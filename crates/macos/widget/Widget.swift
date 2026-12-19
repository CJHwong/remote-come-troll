// The widget extension. It never reads usage itself: the app reads it, writes
// the snapshot, and asks WidgetKit to reload.
import SwiftUI
import WidgetKit

enum AppGroup {
  /// The bundle script writes the App Group into both Info.plist files.
  static var folder: URL? {
    guard let id = Bundle.main.object(forInfoDictionaryKey: "RCTrollAppGroup") as? String else {
      return nil
    }
    return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: id)
  }
}

struct UsageProvider: TimelineProvider {
  func placeholder(in context: Context) -> UsageEntry {
    UsageEntry(date: .now, snapshot: nil, logos: Bundle.main.resourceURL)
  }

  func getSnapshot(in context: Context, completion: @escaping (UsageEntry) -> Void) {
    completion(entry(at: .now))
  }

  /// The app reloads the timeline after every read. Between reads the later
  /// entries move the countdowns every 5 minutes, drop a limit to 0% at its
  /// reset time, and say "Not updating" once the app stops writing.
  func getTimeline(in context: Context, completion: @escaping (Timeline<UsageEntry>) -> Void) {
    let snapshot = SnapshotFile.load(from: AppGroup.folder)
    let now = Date.now
    let end = snapshot?.staleDate ?? now
    var dates = Set(stride(from: 300.0, to: end.timeIntervalSince(now), by: 300).map { now + $0 })
    let resets = snapshot?.machines.flatMap { $0.readings.flatMap(\.resetDates) } ?? []
    dates.formUnion(resets.filter { $0 > now && $0 < end })
    if end > now { dates.insert(end) }
    let entries = ([now] + dates.sorted()).map {
      UsageEntry(date: $0, snapshot: snapshot, logos: Bundle.main.resourceURL)
    }
    completion(Timeline(entries: entries, policy: .never))
  }

  private func entry(at date: Date) -> UsageEntry {
    UsageEntry(date: date, snapshot: SnapshotFile.load(from: AppGroup.folder), logos: Bundle.main.resourceURL)
  }
}

struct PlanUsageWidget: Widget {
  var body: some WidgetConfiguration {
    StaticConfiguration(kind: "rc-troll.usage", provider: UsageProvider()) { entry in
      UsageView(entry: entry)
    }
    .configurationDisplayName("Plan Usage")
    .description("How much of your Claude, Codex and Ollama plan limits you have used.")
    .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
  }
}

/// The same numbers as dials on a dark panel.
struct PlanUsageDashboard: Widget {
  var body: some WidgetConfiguration {
    StaticConfiguration(kind: "rc-troll.dashboard", provider: UsageProvider()) { entry in
      DashboardView(entry: entry)
        .containerBackground(for: .widget) { DashboardBackground() }
    }
    .contentMarginsDisabled()
    .configurationDisplayName("Plan Usage Dashboard")
    .description("Your Claude, Codex and Ollama plan limits as dials.")
    .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
  }
}

struct DashboardView: View {
  let entry: UsageEntry
  @Environment(\.widgetFamily) private var family

  var body: some View { DashboardFace(entry: entry, family: family) }
}

@main
struct PlanUsageWidgets: WidgetBundle {
  var body: some Widget {
    PlanUsageWidget()
    PlanUsageDashboard()
  }
}
