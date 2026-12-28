import SwiftUI

@main
struct OttamApp: App {
    private let activity = Result { try SampleActivity.load() }

    var body: some Scene {
        WindowGroup {
            #if DEBUG
            if let options = LabOptions.launch {
                NavigationStack { LabRunView(options: options) }
            } else {
                content
            }
            #else
            content
            #endif
        }
    }

    @ViewBuilder
    private var content: some View {
        switch activity {
        case .success(let activity):
            RootView(activity: activity)
        case .failure(let error):
            ContentUnavailableView(
                "Sample data didn’t load",
                systemImage: "exclamationmark.triangle",
                description: Text(String(describing: error))
            )
        }
    }
}
