// The dashboard face: a dark panel with half-circle dials. A dial has a track
// with amber and red zones near its end, a fill in the service's color, scale
// marks, and a needle. It follows the design of the earlier LLM usage widget.
import SwiftUI
import WidgetKit

enum Dash {
  static let fill = Color(red: 0.102, green: 0.114, blue: 0.137)
  static let primary = Color.white.opacity(0.92)
  static let secondary = Color.white.opacity(0.72)
  static let tertiary = Color.white.opacity(0.5)
  static let track = Color.white.opacity(0.16)
  static let rule = Color.white.opacity(0.08)
  static let warn = Color(red: 0.886, green: 0.643, blue: 0.361)
  static let full = Color(red: 0.925, green: 0.541, blue: 0.51)

  /// The panel is always dark, so Ollama's black and white brand is white here.
  static func brand(_ provider: String) -> Color {
    provider == "claude" || provider == "codex" ? Palette.brand(provider) : primary
  }

  /// Severity shows in the percent text, never in the service color.
  static func percent(_ value: Double) -> Color {
    switch Level(value) {
    case .normal: return primary
    case .warn: return warn
    case .full: return full
    }
  }
}

/// An opaque panel. WidgetKit cannot show the wallpaper through a widget, and
/// a translucent fill only reads as pale grey.
struct DashboardBackground: View {
  var body: some View {
    ZStack {
      Dash.fill
      LinearGradient(
        colors: [Color.white.opacity(0.05), Color.white.opacity(0.012), .clear],
        startPoint: .top, endPoint: .bottom)
    }
  }
}

/// "1d 19h left", or "reset" once the reset time has passed.
private func countdown(_ left: String) -> String {
  if left.isEmpty { return left }
  if left == "reset" { return L("reset") }
  return String(format: L("%@ left"), left)
}

/// Angles run from 180 (0%) to 360 (100%), clockwise across the top.
private func angle(_ percent: Double) -> Double { 180 + 180 * percent / 100 }

/// One geometry for every part of a dial, so the labels, marks, arc and
/// needle share a center.
private struct DialGeometry {
  let size: CGFloat
  /// Room above the arc for the 50 label, and below for 0 and 100.
  var width: CGFloat { size + 22 }
  var height: CGFloat { size / 2 + 25 }
  var radius: CGFloat { size / 2 }
  var center: CGPoint { CGPoint(x: width / 2, y: size / 2 + 14) }

  func point(_ percent: Double, at distance: CGFloat) -> CGPoint {
    // A CGFloat angle leaves one cos and one sin. With a Double, the Swift on
    // the hosted runner cannot choose between the CoreGraphics and math ones.
    let radians = CGFloat(angle(percent) * .pi / 180)
    return CGPoint(x: center.x + distance * cos(radians), y: center.y + distance * sin(radians))
  }

  /// 0 and 100 sit under the ends of the arc, the others outside it.
  func label(_ percent: Double) -> CGPoint {
    if percent == 0 { return CGPoint(x: center.x - radius, y: center.y + 9) }
    if percent == 100 { return CGPoint(x: center.x + radius, y: center.y + 9) }
    return point(percent, at: radius + 11)
  }
}

private struct Arc: Shape {
  let geometry: DialGeometry
  let from: Double
  let to: Double

  func path(in rect: CGRect) -> Path {
    var path = Path()
    path.addArc(
      center: geometry.center, radius: geometry.radius,
      startAngle: .degrees(angle(from)), endAngle: .degrees(angle(to)), clockwise: false)
    return path
  }
}

private struct Ticks: Shape {
  let geometry: DialGeometry
  let values: [Double]
  let length: CGFloat

  func path(in rect: CGRect) -> Path {
    var path = Path()
    for value in values {
      path.move(to: geometry.point(value, at: geometry.radius + 3))
      path.addLine(to: geometry.point(value, at: geometry.radius + 3 + length))
    }
    return path
  }
}

/// Tapered from the pivot to a fine tip that points left. The frame is
/// centered on the pivot, so a rotation turns it about the pivot.
private struct Needle: Shape {
  let reach: CGFloat
  let tail: CGFloat

  func path(in rect: CGRect) -> Path {
    let pivot = CGPoint(x: rect.midX, y: rect.midY)
    let half = rect.height / 2
    var path = Path()
    path.move(to: CGPoint(x: pivot.x - reach, y: pivot.y))
    path.addLine(to: CGPoint(x: pivot.x, y: pivot.y - half))
    path.addLine(to: CGPoint(x: pivot.x + tail, y: pivot.y - half * 0.6))
    path.addLine(to: CGPoint(x: pivot.x + tail, y: pivot.y + half * 0.6))
    path.addLine(to: CGPoint(x: pivot.x, y: pivot.y + half))
    path.closeSubpath()
    return path
  }
}

struct Dial: View {
  /// nil draws a dash: the tool is not working.
  let percent: Double?
  /// The service's color, for the needle.
  let tint: Color
  var size: CGFloat = 76
  var dim = false

  private let line: CGFloat = 4.5

  var body: some View {
    let geometry = DialGeometry(size: size)
    let value = percent ?? 0
    ZStack(alignment: .topLeading) {
      Group {
        Arc(geometry: geometry, from: 0, to: 80)
          .stroke(Dash.track, style: StrokeStyle(lineWidth: line, lineCap: .round))
        Arc(geometry: geometry, from: 80, to: 95).stroke(Dash.warn.opacity(0.55), lineWidth: line)
        Arc(geometry: geometry, from: 95, to: 100)
          .stroke(Dash.full.opacity(0.65), style: StrokeStyle(lineWidth: line, lineCap: .round))
        Ticks(geometry: geometry, values: [0, 25, 50, 75, 100], length: 3).stroke(Dash.secondary, lineWidth: 1)
        Ticks(geometry: geometry, values: [10, 20, 30, 40, 60, 70, 80, 90], length: 1.8)
          .stroke(Dash.tertiary, lineWidth: 0.7)
        ForEach([0.0, 25, 50, 75, 100], id: \.self) { mark in
          Text("\(Int(mark))").font(.system(size: 7, weight: .medium)).foregroundStyle(Dash.tertiary)
            .fixedSize().position(geometry.label(mark))
        }
      }
      if percent != nil {
        // A car's needle: it crosses the ring to the scale marks and has a
        // short tail behind the pivot. A rotation, not a path, so WidgetKit
        // swings it between entries. At 0% it points left, at 100% right.
        Needle(reach: geometry.radius + 5, tail: 7)
          .fill(tint)
          .frame(width: 2 * (geometry.radius + 5), height: 2.4)
          .rotationEffect(.degrees(value * 1.8))
          .position(geometry.center)
          .shadow(color: .black.opacity(0.45), radius: 1, y: 0.5)
        Circle().fill(tint).frame(width: 7, height: 7).position(geometry.center)
        Circle().fill(Dash.fill).frame(width: 2.5, height: 2.5).position(geometry.center)
      } else {
        Text("–").font(.system(size: size * 0.22, weight: .semibold)).foregroundStyle(Dash.secondary)
          .position(x: geometry.center.x, y: geometry.center.y - size * 0.15)
      }
    }
    .frame(width: geometry.width, height: geometry.height, alignment: .topLeading)
    .opacity(dim ? 0.5 : 1)
    .accessibilityElement()
    .accessibilityValue(
      percent.map { String(format: L("%d percent"), Int($0.rounded())) } ?? L("Not working")
    )
  }
}

/// The logo left of the tool name.
struct ToolName: View {
  let line: ToolLine
  let entry: UsageEntry
  var size: CGFloat = 12

  var body: some View {
    HStack(spacing: 5) {
      Logo(provider: line.reading.provider, folder: entry.logos)
        .frame(width: size + 1, height: size + 1)
        .foregroundStyle(Dash.brand(line.reading.provider))
      Text(line.title).font(.system(size: size, weight: .semibold)).foregroundStyle(Dash.primary)
        .lineLimit(1).minimumScaleFactor(0.75)
    }
  }
}

/// The 5-hour limit under a weekly dial: label, countdown, percent and a thin bar.
struct ShortBar: View {
  let window: Window
  let tint: Color
  let date: Date
  var width: CGFloat = 96

  var body: some View {
    let used = window.used(at: date)
    VStack(spacing: 2) {
      HStack(spacing: 3) {
        (Text(L("5h") + " ").foregroundColor(Dash.tertiary)
          + Text(countdown(window.left(at: date))).foregroundColor(Dash.secondary))
          .lineLimit(1)
        Spacer(minLength: 2)
        Text(percentText(used)).fontWeight(.semibold).foregroundStyle(Dash.percent(used))
          .contentTransition(.numericText(value: used))
      }
      .font(.system(size: 9.5, weight: .medium)).monospacedDigit()
      ZStack(alignment: .leading) {
        Capsule().fill(Dash.track)
        Capsule().fill(tint).frame(width: used > 0 ? max(width * used / 100, 3) : 0)
      }
      .frame(height: 3)
    }
    .frame(width: width)
  }
}

/// One tool in a row of tools: dial, name and percent, countdown, 5-hour bar.
struct DialColumn: View {
  let line: ToolLine
  let entry: UsageEntry
  var size: CGFloat = 84

  var body: some View {
    let reading = line.reading
    let tint = Dash.brand(reading.provider)
    let primary = reading.working ? reading.primary : nil
    let used = primary?.used(at: entry.date)
    VStack(spacing: 2) {
      Dial(percent: used, tint: tint, size: size, dim: entry.stale)
        .padding(.bottom, 4)
      HStack(spacing: 4) {
        ToolName(line: line, entry: entry)
        if let used {
          Text(percentText(used)).font(.system(size: 12, weight: .semibold)).monospacedDigit()
            .foregroundStyle(Dash.percent(used))
            .contentTransition(.numericText(value: used))
        }
      }
      Group {
        if let primary {
          Text("\(primary.label) ").foregroundColor(Dash.tertiary)
            + Text(countdown(primary.left(at: entry.date)))
        } else {
          Text(L("Not working"))
        }
      }
      .font(.system(size: 10, weight: .medium)).foregroundStyle(Dash.secondary).lineLimit(1)
      if let secondary = reading.working ? reading.secondary : nil {
        ShortBar(window: secondary, tint: tint, date: entry.date).padding(.top, 2)
      }
    }
    .frame(maxWidth: .infinity, alignment: .top)
  }
}

/// One limit: a dial with its percent and countdown under it, each on one line.
struct DialCell: View {
  let window: Window?
  let tint: Color
  let entry: UsageEntry
  var size: CGFloat = 64

  var body: some View {
    VStack(spacing: 1) {
      if let window {
        let used = window.used(at: entry.date)
        Dial(percent: used, tint: tint, size: size, dim: entry.stale)
        Text(percentText(used)).font(.system(size: 14, weight: .semibold)).monospacedDigit()
          .foregroundStyle(Dash.percent(used))
          .contentTransition(.numericText(value: used))
        Text(countdown(window.left(at: entry.date))).font(.system(size: 9.5, weight: .medium))
          .foregroundStyle(Dash.secondary).lineLimit(1).fixedSize()
      }
    }
    .frame(maxWidth: .infinity)
  }
}

struct DashboardFace: View {
  let entry: UsageEntry
  let family: WidgetFamily

  private var lines: [ToolLine] { entry.snapshot?.lines ?? [] }

  var body: some View {
    VStack(spacing: 4) {
      if lines.isEmpty {
        Text(L("Choose the tools to track in Remote Come Troll, Settings, Plan usage."))
          .font(.system(size: 11)).foregroundStyle(Dash.secondary).multilineTextAlignment(.center)
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      } else {
        content
      }
      if let problem = entry.snapshot?.problem {
        Text(problem).font(.system(size: 9)).foregroundStyle(Dash.warn).lineLimit(1)
      }
      footer
    }
    .padding(.horizontal, family == .systemSmall ? 12 : 16)
    .padding(.top, 12)
    .padding(.bottom, 12)
  }

  /// The same words as the bar widget, small and out of the way. Only a
  /// stopped app gets a colored line.
  private var footer: some View {
    HStack(spacing: 4) {
      if entry.stale {
        Circle().fill(Dash.warn).frame(width: 5, height: 5)
        Text(L("Not updating")).foregroundStyle(Dash.warn)
      } else if let read = entry.snapshot?.readDate {
        HStack(spacing: 3) {
          Text(L("Read at")).foregroundStyle(Dash.tertiary.opacity(0.8))
          Text(read, style: .time).foregroundStyle(Dash.tertiary.opacity(0.8))
        }
      }
    }
    // Centered, because the rounded corners clip a line at either edge.
    .frame(maxWidth: .infinity)
    .font(.system(size: 8, design: .monospaced)).lineLimit(1)
  }

  @ViewBuilder private var content: some View {
    switch family {
    case .systemSmall: small
    case .systemLarge, .systemExtraLarge: grid(rows: 4)
    default:
      if lines.count == 1 { grid(rows: 1) } else { medium }
    }
  }

  /// The tool closest to a limit, with the others as logo and percent below.
  private var small: some View {
    let ranked = lines.sorted { $0.reading.worst(at: entry.date) > $1.reading.worst(at: entry.date) }
    return VStack(spacing: 6) {
      if let first = ranked.first {
        DialColumn(line: first, entry: entry, size: 64)
      }
      HStack(spacing: 10) {
        ForEach(ranked.dropFirst().prefix(3)) { line in
          let worst = line.reading.worst(at: entry.date)
          HStack(spacing: 3) {
            Logo(provider: line.reading.provider, folder: entry.logos).frame(width: 10, height: 10)
              .foregroundStyle(Dash.brand(line.reading.provider))
            Text(line.reading.working ? percentText(worst) : "–")
              .foregroundStyle(Level(worst) == .normal ? Dash.secondary : Dash.percent(worst))
          }
        }
      }
      .font(.system(size: 9.5, weight: .medium)).monospacedDigit()
      Spacer(minLength: 0)
    }
  }

  private var medium: some View {
    HStack(alignment: .top, spacing: 8) {
      ForEach(lines.prefix(3)) { DialColumn(line: $0, entry: entry) }
    }
    .frame(maxHeight: .infinity)
  }

  /// A fixed grid: the tool on the left, then a 5-hour and a 7-day column, so
  /// every dial lines up. A plan without a limit leaves its cell empty. The
  /// rows share the height evenly.
  private func grid(rows: Int) -> some View {
    let shown = Array(lines.prefix(rows))
    let nameWidth: CGFloat = 78
    return VStack(spacing: 0) {
      HStack(spacing: 0) {
        Color.clear.frame(width: nameWidth, height: 1)
        Text(L("5-hour")).frame(maxWidth: .infinity)
        Text(L("7-day")).frame(maxWidth: .infinity)
      }
      .font(.system(size: 9.5, weight: .medium)).foregroundStyle(Dash.tertiary)
      ForEach(Array(shown.enumerated()), id: \.element.id) { index, line in
        if index > 0 { Rectangle().fill(Dash.rule).frame(height: 0.5) }
        let reading = line.reading
        let tint = Dash.brand(reading.provider)
        HStack(spacing: 0) {
          ToolName(line: line, entry: entry, size: 12.5).frame(width: nameWidth, alignment: .leading)
          if reading.working {
            DialCell(window: reading.planWindows.first { $0.span == "session" }, tint: tint, entry: entry)
            DialCell(window: reading.planWindows.first { $0.span == "weekly" }, tint: tint, entry: entry)
          } else {
            Text(reading.reason ?? L("Not working")).font(.system(size: 10)).foregroundStyle(Dash.secondary)
              .lineLimit(2).frame(maxWidth: .infinity)
          }
        }
        .frame(maxHeight: .infinity)
      }
    }
  }
}
