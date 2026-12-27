import Foundation
import OttamBackendClient

actor AgentPermissionRouter {
    private struct Registration: Sendable {
        var workspaceID: WorkspaceID
        var conversationID: ConversationID?
        var focusOrder: UInt64
        var handler: AgentPermissionHandler
        var questionHandler: AgentQuestionHandler?
    }

    private var registrations: [AgentPermissionRegistrationToken: Registration] = [:]
    private var focusOrder: UInt64 = 0

    func register(
        workspaceID: WorkspaceID,
        conversationID: ConversationID?,
        handler: @escaping AgentPermissionHandler,
        questionHandler: AgentQuestionHandler?
    ) -> AgentPermissionRegistrationToken {
        focusOrder &+= 1
        let token = AgentPermissionRegistrationToken()
        registrations[token] = Registration(
            workspaceID: workspaceID,
            conversationID: conversationID,
            focusOrder: focusOrder,
            handler: handler,
            questionHandler: questionHandler
        )
        return token
    }

    func update(
        _ token: AgentPermissionRegistrationToken,
        workspaceID: WorkspaceID,
        conversationID: ConversationID?
    ) {
        guard var registration = registrations[token] else { return }
        registration.workspaceID = workspaceID
        registration.conversationID = conversationID
        registrations[token] = registration
    }

    func focus(_ token: AgentPermissionRegistrationToken) {
        guard var registration = registrations[token] else { return }
        focusOrder &+= 1
        registration.focusOrder = focusOrder
        registrations[token] = registration
    }

    func unregister(_ token: AgentPermissionRegistrationToken) {
        registrations.removeValue(forKey: token)
    }

    func handle(_ request: AgentClientRequest) async -> AgentClientResponse {
        switch request.method {
        case "agent.requestPermission":
            guard let envelope = try? JSONDecoder().decode(
                AgentClientRequestEnvelope<AgentRequestPermissionParams>.self,
                from: request.payload
            ) else {
                return .failure(
                    AgentProtocolError(code: -32602, message: "invalid permission request")
                )
            }
            let params = envelope.params
            let registration = route(workspaceID: params.workspaceID, conversationID: params.conversationID)
            let outcome = if let registration {
                await registration.handler(params)
            } else {
                AgentPermissionOutcome.cancelled
            }
            return .success(outcome.jsonValue)
        case "agent.askQuestion":
            guard let envelope = try? JSONDecoder().decode(
                AgentClientRequestEnvelope<AgentAskQuestionParams>.self,
                from: request.payload
            ) else {
                return .failure(
                    AgentProtocolError(code: -32602, message: "invalid question request")
                )
            }
            let params = envelope.params
            let handler = route(workspaceID: params.workspaceID, conversationID: params.conversationID)?
                .questionHandler
            let outcome = if let handler {
                await handler(params)
            } else {
                AgentQuestionOutcome.cancelled
            }
            return .success(outcome.jsonValue)
        default:
            return .failure(AgentProtocolError(code: -32601, message: "method not found"))
        }
    }

    /// The registration for a request: the most recently focused one in its
    /// workspace, preferring one bound to its conversation.
    private func route(workspaceID: WorkspaceID?, conversationID: ConversationID?) -> Registration? {
        registrations.values
            .filter { registration in
                workspaceID == nil || workspaceID == registration.workspaceID
            }
            .max { lhs, rhs in
                let lhsExact = lhs.conversationID != nil && lhs.conversationID == conversationID
                let rhsExact = rhs.conversationID != nil && rhs.conversationID == conversationID
                if lhsExact != rhsExact {
                    return !lhsExact && rhsExact
                }
                return lhs.focusOrder < rhs.focusOrder
            }
    }
}

private struct AgentClientRequestEnvelope<Params: Decodable>: Decodable {
    var params: Params
}
