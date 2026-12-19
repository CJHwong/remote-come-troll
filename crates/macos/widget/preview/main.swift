// Draws each widget size from a snapshot file into PNG files, so a check can
// look at the faces without the widget gallery.
// usage: preview SNAPSHOT.json LOGO_FOLDER OUT_FOLDER [NOW_SECONDS]
import AppKit
import SwiftUI
import WidgetKit

let arguments = CommandLine.arguments
guard arguments.count >= 4 else {
  FileHandle.standardError.write("usage: preview SNAPSHOT.json LOGO_FOLDER OUT_FOLDER [NOW_SECONDS]\n".data(using: .utf8)!)
  exit(2)
}
let file = URL(fileURLWithPath: arguments[1])
guard let data = try? Data(contentsOf: file), let snapshot = try? JSONDecoder().decode(Snapshot.self, from: data) else {
  FileHandle.standardError.write("cannot read \(file.path)\n".data(using: .utf8)!)
  exit(1)
}
let now = arguments.count > 4 ? Date(timeIntervalSince1970: Double(arguments[4])!) : Date()
let entry = UsageEntry(date: now, snapshot: snapshot, logos: URL(fileURLWithPath: arguments[2]))
let sizes: [(String, WidgetFamily, CGSize)] = [
  ("small", .systemSmall, CGSize(width: 170, height: 170)),
  ("medium", .systemMedium, CGSize(width: 364, height: 170)),
  ("large", .systemLarge, CGSize(width: 364, height: 382)),
]
MainActor.assumeIsolated {
  @MainActor func save(_ face: some View, _ name: String) {
    let renderer = ImageRenderer(content: face)
    renderer.scale = 2
    guard let image = renderer.cgImage else { exit(1) }
    let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])!
    let out = URL(fileURLWithPath: arguments[3]).appendingPathComponent("\(name).png")
    try! png.write(to: out)
    print(out.path)
  }
  for (name, family, size) in sizes {
    for scheme in [ColorScheme.light, .dark] {
      let face = UsageFace(entry: entry, family: family)
        .padding(16)
        .frame(width: size.width, height: size.height, alignment: .topLeading)
        .background(scheme == .dark ? Color(white: 0.12) : Color(white: 0.97))
        .environment(\.colorScheme, scheme)
      save(face, "\(name)-\(scheme == .dark ? "dark" : "light")")
    }
    let dashboard = DashboardFace(entry: entry, family: family)
      .frame(width: size.width, height: size.height)
      .background(DashboardBackground())
      .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
    save(dashboard, "dashboard-\(name)")
  }
}
