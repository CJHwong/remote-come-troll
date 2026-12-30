// The bar face. It follows the web console strip: a logo, the tool name, and
// one meter per limit the plan reports. Each tool has its own color.
import AppKit
import SwiftUI
import WidgetKit

struct UsageEntry: TimelineEntry {
  let date: Date
  let snapshot: Snapshot?
  /// Where the brand logos are.
  let logos: URL?

  var stale: Bool { snapshot.map { date >= $0.staleDate } ?? false }
}

enum Palette {
  static func dynamic(_ light: NSColor, _ dark: NSColor) -> Color {
    Color(nsColor: NSColor(name: nil) { appearance in
      appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
    })
  }
  static func rgb(_ hex: UInt32) -> NSColor {
    NSColor(
      srgbRed: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
      blue: CGFloat(hex & 0xff) / 255, alpha: 1)
  }
  static let warn = dynamic(rgb(0x9b5a0c), rgb(0xe2a45c))
  static let full = dynamic(rgb(0xa43a33), rgb(0xec8a82))

  /// The service's own color. Ollama's brand is black and white, so it is the
  /// text color of the face.
  static func brand(_ provider: String) -> Color {
    switch provider {
    case "claude": return Color(nsColor: rgb(0xd97757))
    case "codex": return Color(nsColor: rgb(0x10a37f))
    default: return dynamic(rgb(0x1f1f1f), rgb(0xf2f2f2))
    }
  }

  /// Severity shows in the percent text, never in the service color.
  static func percent(_ value: Double) -> AnyShapeStyle {
    switch Level(value) {
    case .normal: return AnyShapeStyle(.secondary)
    case .warn: return AnyShapeStyle(warn)
    case .full: return AnyShapeStyle(full)
    }
  }
}

struct Logo: View {
  let provider: String
  let folder: URL?

  var body: some View {
    if let image = image {
      Image(nsImage: image).resizable().renderingMode(.template).scaledToFit()
    } else {
      Circle().fill(.secondary)
    }
  }

  private var image: NSImage? {
    guard let folder else { return nil }
    let file = provider == "codex" ? "openai" : provider
    let image = NSImage(contentsOf: folder.appendingPathComponent("\(file).svg"))
    image?.isTemplate = true
    return image
  }
}

func percentText(_ value: Double) -> String { "\(Int(value.rounded()))%" }

struct Bar: View {
  let fraction: Double
  let tint: Color
  var height: CGFloat = 4

  var body: some View {
    GeometryReader { box in
      ZStack(alignment: .leading) {
        Capsule().fill(.quaternary)
        Capsule().fill(tint).frame(width: fraction > 0 ? max(box.size.width * fraction, 3) : 0)
      }
    }
    .frame(height: height)
  }
}

struct Meter: View {
  let window: Window
  let tint: Color
  let date: Date

  var body: some View {
    let used = window.used(at: date)
    VStack(alignment: .leading, spacing: 2) {
      HStack(spacing: 3) {
        Text(window.label).foregroundStyle(.tertiary)
        Text(percentText(used)).fontWeight(.medium).foregroundStyle(Palette.percent(used))
          .contentTransition(.numericText(value: used))
      }
      .font(.system(size: 9.5, design: .monospaced))
      Bar(fraction: used / 100, tint: tint)
    }
  }
}

struct ReadingRow: View {
  let line: ToolLine
  let entry: UsageEntry
  /// The small widget shows one meter, the limit closest to running out.
  let compact: Bool

  var body: some View {
    let reading = line.reading
    let tint = Palette.brand(reading.provider)
    HStack(spacing: 8) {
      Logo(provider: reading.provider, folder: entry.logos).frame(width: 15, height: 15)
        .foregroundStyle(tint)
      if !compact {
        Text(line.title).font(.system(size: 12.5)).lineLimit(1).frame(width: 52, alignment: .leading)
      }
      if !reading.working {
        Text(L("Not working")).font(.system(size: 11)).foregroundStyle(.secondary)
        Spacer(minLength: 0)
      } else if compact, let worst = reading.worstWindow(at: entry.date) {
        Meter(window: worst, tint: tint, date: entry.date)
      } else {
        HStack(spacing: 10) {
          ForEach(reading.planWindows) { Meter(window: $0, tint: tint, date: entry.date) }
        }
      }
    }
  }
}

/// The large size: one block per tool, one full-width bar per limit with its
/// countdown. The blocks share the height evenly.
struct ToolBlock: View {
  let line: ToolLine
  let entry: UsageEntry

  var body: some View {
    let reading = line.reading
    let tint = Palette.brand(reading.provider)
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 7) {
        Logo(provider: reading.provider, folder: entry.logos).frame(width: 15, height: 15)
          .foregroundStyle(tint)
        Text(line.title).font(.system(size: 13, weight: .semibold)).lineLimit(1)
      }
      if reading.working {
        ForEach(reading.planWindows) { window in
          let used = window.used(at: entry.date)
          HStack(spacing: 8) {
            Text(window.label).foregroundStyle(.tertiary).frame(width: 18, alignment: .leading)
            Bar(fraction: used / 100, tint: tint, height: 5)
            Text(percentText(used)).fontWeight(.medium).foregroundStyle(Palette.percent(used))
              .frame(width: 34, alignment: .trailing)
              .contentTransition(.numericText(value: used))
            Text(left(window)).foregroundStyle(.tertiary)
              .frame(width: 70, alignment: .trailing)
          }
          .font(.system(size: 10, design: .monospaced))
          .lineLimit(1)
        }
      } else {
        Text(reading.reason ?? L("Not working")).font(.system(size: 11)).foregroundStyle(.secondary)
          .lineLimit(2)
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
  }

  private func left(_ window: Window) -> String {
    let left = window.left(at: entry.date)
    if left.isEmpty { return left }
    if left == "reset" { return L("reset") }
    return String(format: L("%@ left"), left)
  }
}

/// WidgetKit sets the family. The preview passes it, because the environment
/// value is read-only.
struct UsageView: View {
  let entry: UsageEntry
  @Environment(\.widgetFamily) private var family

  var body: some View { UsageFace(entry: entry, family: family) }
}

struct UsageFace: View {
  let entry: UsageEntry
  let family: WidgetFamily

  private var large: Bool { family == .systemLarge || family == .systemExtraLarge }

  var body: some View {
    VStack(alignment: .leading, spacing: 9) {
      if let snapshot = entry.snapshot, !snapshot.lines.isEmpty {
        if large {
          ForEach(snapshot.lines.prefix(4)) { ToolBlock(line: $0, entry: entry) }
        } else {
          ForEach(snapshot.lines.prefix(3)) {
            ReadingRow(line: $0, entry: entry, compact: family == .systemSmall)
          }
          Spacer(minLength: 0)
        }
        if let problem = snapshot.problem {
          Text(problem).font(.system(size: 10)).foregroundStyle(Palette.warn).lineLimit(2)
        }
        footer(snapshot)
      } else {
        Text(L("Plan usage")).font(.headline)
        Text(L("Choose the tools to track in Remote Come Troll, Settings, Plan usage."))
          .font(.caption).foregroundStyle(.secondary)
        Spacer(minLength: 0)
      }
    }
    .containerBackground(.background, for: .widget)
  }

  private func footer(_ snapshot: Snapshot) -> some View {
    Group {
      if entry.stale {
        Text(L("Not updating")).foregroundStyle(Palette.warn)
      } else if let read = snapshot.readDate {
        HStack(spacing: 3) {
          Text(L("Read at")).foregroundStyle(.tertiary)
          Text(read, style: .time).foregroundStyle(.tertiary)
        }
      }
    }
    .font(.system(size: 8, design: .monospaced))
  }
}
