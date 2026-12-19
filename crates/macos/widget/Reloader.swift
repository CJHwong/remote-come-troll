// WidgetKit has no C interface, and it accepts a reload only from the app's
// main executable. The Rust app loads this library and calls the function.
import WidgetKit

@_cdecl("rc_troll_reload_widgets")
public func reloadWidgets() {
  // Both faces, the bars and the dashboard, read the same snapshot.
  WidgetCenter.shared.reloadAllTimelines()
}
