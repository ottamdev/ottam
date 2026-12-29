#if DEBUG
import SwiftUI

/// Development only: replays the transcript fixtures into each candidate
/// container, to compare them by hand or by measurement.
struct TranscriptLab: View {
    @State private var options = LabOptions()

    var body: some View {
        Form {
            Picker("Container", selection: $options.container) {
                Text("ScrollView").tag(LabContainer.stack)
                Text("List").tag(LabContainer.list)
                Text("UICollectionView").tag(LabContainer.collection)
            }
            Picker("Text", selection: $options.text) {
                Text("SwiftUI Text").tag(LabTextKind.swiftUI)
                Text("UITextView").tag(LabTextKind.uiKit)
                Text("UITextView per run").tag(LabTextKind.run)
                Text("Native").tag(LabTextKind.native)
                Text("SwiftUI Text, selected across").tag(LabTextKind.drawn)
            }
            Picker("Reply", selection: $options.reply) {
                Text("Everything").tag(LabFixture.Reply.mixed)
                Text("Text only").tag(LabFixture.Reply.text)
                Text("Long code block").tag(LabFixture.Reply.code)
            }
            Picker("Tokens per second", selection: $options.speed.tokensPerSecond) {
                ForEach([50.0, 100, 150, 400, 800], id: \.self) { Text($0, format: .number) }
            }
            Toggle("Tokens arrive in handfuls", isOn: $options.speed.isUneven)
            Picker("Update every", selection: $options.speed.secondsBetweenUpdates) {
                Text("33 ms").tag(1.0 / 30)
                Text("67 ms").tag(1.0 / 15)
                Text("100 ms").tag(1.0 / 10)
            }
            Picker("Fade", selection: $options.fade) {
                ForEach(LabFade.allCases, id: \.self) { Text($0.name).tag($0) }
            }
            Toggle("Animations", isOn: $options.isAnimated)
            Picker("History", selection: $options.history) {
                Text("40 turns, 250 KB").tag(LabFixture.History.short)
                Text("500 turns, 4 MB").tag(LabFixture.History.long)
            }
            NavigationLink("Stream a reply") { LabRunView(options: options) }
        }
        .navigationTitle("Transcript Lab")
        .navigationBarTitleDisplayMode(.inline)
    }
}

struct LabRunView: View {
    @State private var runner: LabRunner

    init(options: LabOptions) {
        _runner = State(initialValue: LabRunner(options))
    }

    var body: some View {
        ZStack {
            if let transcript = runner.transcript {
                LabTranscriptView(container: runner.options.container, transcript: transcript)
                    .environment(\.labTextKind, runner.options.text)
                    .environment(\.labTagsRows, [.open, .follow, .back, .hold].contains(runner.options.scenario))
            } else {
                ProgressView("Loading")
            }
        }
        .navigationTitle(runner.options.container.rawValue)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let place = runner.place {
                ToolbarItemGroup(placement: .bottomBar) {
                    Text(place.summary)
                        .monospacedDigit()
                        .fixedSize()
                        // Leaves room for the buttons at the largest text size.
                        .dynamicTypeSize(...DynamicTypeSize.large)
                        .accessibilityValue(place.rowNumber.map(String.init) ?? "")
                        .accessibilityIdentifier("lab.place")
                    Spacer()
                    Button("Grow", systemImage: "arrow.up.and.down", action: runner.growRowAbove)
                    Button("Older", systemImage: "text.insert", action: runner.loadOlder)
                    Button("Largest", systemImage: "textformat.size", action: runner.useLargestText)
                }
            }
        }
        .task { await runner.run() }
    }
}
#endif
