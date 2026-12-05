import OttamAccessibility
import ScenarioKit

public extension UIScenarioDefinition {
    static let chatKeepsDrafts = UIScenarioDefinition(
        descriptor: ScenarioDescriptor(
            id: "chat.keeps-drafts",
            description: "Leave unsent text in two chats and New Chat, switch between them, then send one and see the others stay.",
            tags: ["chat", "composer", "focused"],
            requirements: ["Accessibility", "Screen Recording", "ottam-test-acp"]
        ),
        // A project root, for the Worktree checkbox.
        launchConfiguration: ScenarioLaunchConfiguration(
            validationProfile: "focused",
            routes: "chat",
            fixtures: ["deterministic Rust ACP adapter", "deterministic Git project"],
            fixtureRequirements: [.testACP, .deterministicProject]
        ),
        preparation: waitForChat
    ) { context in
        let composer = context.element(id: AccessibilityID.chatComposer)
        let submit = context.element(id: AccessibilityID.chatSubmit)
        let worktree = context.element(id: AccessibilityID.chatWorktreeToggle)
        func openNewChat() async throws {
            try await context.pressControl(named: "New Chat", waitForText: "New Chat")
            try await context.waitFor(.exists(worktree), timeout: 10)
        }
        func open(_ title: String) async throws {
            try await context.selectListRow(named: title, waitForText: title)
            try await context.waitFor(.notExists(worktree), timeout: 10)
        }
        func send(prompts: Int) async throws {
            try context.armACP(.complete, reply: "Done.")
            try await context.press(submit)
            try await context.waitForACPPromptCount(prompts, timeout: 30)
            try await context.waitFor(.valueEquals(submit, "ready"), timeout: 30)
            try await context.waitFor(.valueEquals(composer, ""), timeout: 5)
        }
        func expect(_ draft: String) async throws {
            try await context.waitFor(.valueEquals(composer, draft), timeout: 5)
        }

        try await context.setValue("First chat", on: composer)
        try await send(prompts: 1)
        try await openNewChat()
        try await expect("")
        try await context.setValue("Second chat", on: composer)
        try await send(prompts: 2)

        try await context.setValue("Unsent in second", on: composer)
        try await open("First chat")
        try await expect("")
        try await context.setValue("Unsent in first", on: composer)
        try await openNewChat()
        try await expect("")
        try await context.press(worktree)
        try await context.setValue("Unsent in new chat", on: composer)

        try await open("Second chat")
        try await expect("Unsent in second")
        try await context.capture(routeCapture(id: "drafts-second", required: [AccessibilityID.chatComposer]))
        try await open("First chat")
        try await expect("Unsent in first")
        try await context.capture(routeCapture(id: "drafts-first", required: [AccessibilityID.chatComposer]))
        try await openNewChat()
        try await expect("Unsent in new chat")
        try await context.assert(.valueEquals(worktree, "1"))
        try await context.capture(routeCapture(id: "drafts-new-chat", required: [AccessibilityID.chatComposer]))

        // Sending one clears only that one.
        try await open("First chat")
        try await expect("Unsent in first")
        try await send(prompts: 3)
        try await open("Second chat")
        try await expect("Unsent in second")
        try await openNewChat()
        try await expect("Unsent in new chat")
        try await send(prompts: 4)
        try await openNewChat()
        try await expect("")
        try await context.assert(.valueEquals(worktree, "0"))
    }
}
