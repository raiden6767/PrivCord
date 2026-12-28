# Product Requirements Document
## PrivCord – Universal Messaging Interoperability

**Version:** 1.0\
**Date:** December 20, 2026\
**Project:** PrivCord\
**Feature:** Cross-Application Messaging and Protocol Interoperability\
**Status:** Proposed\
**Primary Integration:** BitChat

---

# 1. Executive Summary

PrivCord shall evolve into a universal, privacy-first communication platform capable of communicating with compatible external messaging applications and decentralized networks.

Instead of requiring every participant to install PrivCord, users should be able to discover, communicate with, and exchange supported messages with users of external applications such as BitChat.

The system must support both internet-based and offline communication wherever the external protocol permits.

PrivCord must retain its independent messaging infrastructure, existing functionality, security guarantees, and identity system.

External integrations must be modular, optional, independently testable, and maintainable.

# 2. Product Vision

Build a unified communication platform that removes application-level barriers without compromising user privacy, security, or communication reliability.

PrivCord should eventually allow users to communicate across multiple decentralized messaging networks through a single interface.

The long-term objective is to become a universal communication client capable of operating across:

- Internet-based networks.
- Bluetooth mesh networks.
- Peer-to-peer networks.
- Federated messaging networks.
- Decentralized relay networks.
- Supported external radio hardware.

PrivCord must not depend on any single external application, centralized service, or proprietary API for its native functionality.

# 3. Problem Statement

Modern messaging applications operate within isolated ecosystems.

Users are typically required to install the same application to communicate with one another. This creates several problems:

- Fragmented communication networks.
- Limited adoption of new messaging applications.
- Dependence on centralized infrastructure.
- Communication failures during internet outages.
- Multiple applications required for different communication methods.
- Inconsistent privacy and security guarantees.

PrivCord can address these problems by implementing compatible external communication protocols directly.

# 4. Product Objectives

## 4.1 Primary Objectives

1. Enable direct communication between PrivCord and unmodified BitChat clients.
2. Support compatible offline Bluetooth mesh communication.
3. Support encrypted private communication where protocol compatibility permits.
4. Introduce a modular protocol adapter architecture.
5. Preserve existing PrivCord functionality.
6. Prevent silent security downgrades.
7. Provide a unified and understandable messaging experience.
8. Establish a foundation for additional messaging protocols.
9. Avoid mandatory external servers or paid APIs for interoperability.
10. Maintain reliable performance and acceptable battery consumption.

## 4.2 Non-Goals

The initial implementation shall not attempt to:

- Replace PrivCord's native protocol.
- Integrate every messaging application simultaneously.
- Reverse-engineer restricted proprietary services without authorization.
- Circumvent external platform restrictions.
- Automatically bridge private conversations between networks.
- Guarantee feature parity across incompatible protocols.
- Introduce unsupported encryption mechanisms.
- Claim compatibility before successful testing against official clients.

# 5. Mandatory Pre-Implementation Audit

Before writing or modifying production code, the development agent must perform a comprehensive audit of the existing PrivCord repository.

The audit must identify:

- Existing application architecture.
- Programming languages and frameworks.
- Native messaging protocol.
- Bluetooth implementation.
- Peer discovery mechanisms.
- Encryption and key management.
- Message serialization.
- Message routing.
- Offline communication capabilities.
- Media transfer implementation.
- Voice messaging implementation.
- Local storage and database architecture.
- Background services.
- Permission management.
- Existing automated tests.
- Known bugs and architectural limitations.
- Platform-specific restrictions.
- Existing security vulnerabilities.
- Dependency and licensing risks.

The agent must also inspect the current official BitChat repositories, protocol documentation, supported releases, and licensing terms.

Reference repositories:

- github.com/permissionlesstech/bitchat
- github.com/permissionlesstech/bitchat-android

Do not rely exclusively on outdated documentation, assumptions, or third-party summaries.

Verify actual packet structures, cryptographic requirements, and protocol behavior against the official implementation.

Produce an implementation plan based on verified findings before making major architectural changes.

# 6. Proposed System Architecture

PrivCord shall introduce a Universal Messaging Interoperability Layer.

The architecture shall contain the following logical components:

    PrivCord Application
           |
    Unified Messaging Interface
           |
    PrivCord Messaging Core
           |
    Protocol Manager
           |
    Universal Interoperability Layer
           |
           +-- PrivCord Native Adapter
           |
           +-- BitChat Mesh Adapter
           |
           +-- Nostr Adapter
           |
           +-- Future Protocol Adapters
                 |
                 +-- Matrix
                 +-- Meshtastic
                 +-- XMPP
                 +-- Other Compatible Networks

This architecture is conceptual. The final implementation must follow the existing project's language, framework, and architectural conventions.

Avoid unnecessary framework migrations or complete application rewrites.

# 7. Universal Protocol Adapter System

## 7.1 Adapter Requirements

Each protocol adapter must independently manage its supported capabilities.

The common adapter contract should include equivalent operations for:

- Initialization.
- Shutdown.
- Peer discovery.
- Peer identification.
- Connection establishment.
- Session management.
- Message transmission.
- Message reception.
- Encryption and decryption.
- Capability reporting.
- Connection state reporting.
- Error reporting.
- Health monitoring.
- Delivery status reporting.
- Resource cleanup.

The exact interface must be adapted to the existing PrivCord codebase.

## 7.2 Adapter Isolation

Each external adapter must be isolated from PrivCord's native protocol wherever practical.

A failure in one adapter must not:

- Crash the application.
- Disable native messaging.
- Corrupt another adapter's state.
- Expose private keys belonging to another protocol.
- Cause uncontrolled resource consumption.
- Prevent the user from accessing existing conversations.

## 7.3 Protocol Lifecycle Management

The Protocol Manager must support:

- Enabling and disabling protocols.
- Starting and stopping protocol services.
- Monitoring protocol health.
- Recovering from recoverable failures.
- Handling permission changes.
- Managing background execution.
- Preventing conflicting resource usage.
- Reporting protocol availability.

External protocols must be disabled by default unless explicitly enabled by the user.

# 8. BitChat Integration

BitChat shall be the first external messaging integration.

## 8.1 Peer Discovery

PrivCord must be capable of discovering compatible BitChat devices using the appropriate Bluetooth discovery mechanisms.

Requirements:

- Recognize compatible service identifiers.
- Process supported advertisements.
- Identify compatible protocol versions.
- Distinguish native PrivCord peers from BitChat peers.
- Prevent duplicate peer entries.
- Remove or mark unavailable peers appropriately.
- Handle devices entering and leaving communication range.
- Avoid relying on display names as trusted identities.

The implementation must be tested against official, unmodified BitChat clients.

## 8.2 Public Messaging

PrivCord users should be able to participate in supported BitChat public mesh conversations.

Requirements:

- Receive supported public messages.
- Send correctly formatted public messages.
- Display sender information.
- Handle duplicate messages.
- Process message ordering where supported.
- Support compatible message fragmentation and reassembly.
- Reject malformed packets safely.
- Clearly distinguish public messages from private encrypted messages.

Public conversations must never be misleadingly presented as end-to-end encrypted private conversations.

## 8.3 Private Messaging

PrivCord must implement compatible private messaging only after the relevant cryptographic behavior has been verified.

Requirements:

- Compatible cryptographic handshakes.
- Correct public-key handling.
- Secure session establishment.
- Authenticated encryption.
- Replay protection.
- Session expiration and recovery.
- Key-change detection.
- Identity verification.
- Secure storage of private keys.

The development agent must not invent custom cryptographic algorithms or substitute incompatible encryption mechanisms.

If secure interoperability cannot be established, private messaging must remain unavailable.

## 8.4 Mesh Routing

Where supported by the verified external protocol, PrivCord should participate in mesh communication.

Requirements:

- Receive and process supported relay packets.
- Forward eligible packets.
- Prevent routing loops.
- Respect packet lifetime and hop limits.
- Deduplicate previously processed packets.
- Apply protocol-compatible routing behavior.
- Prevent uncontrolled retransmission.
- Handle intermittent connectivity.
- Limit resource usage.

PrivCord must not introduce routing behavior that disrupts the existing BitChat network.

## 8.5 Offline Communication

Compatible messaging must function without:

- Internet connectivity.
- Mobile data.
- Wi-Fi internet access.
- PrivCord-hosted servers.
- External cloud services.

Bluetooth must remain available where required.

Offline messaging must be tested using physical devices with internet connectivity disabled.

## 8.6 Internet-Based BitChat Compatibility

Investigate the current BitChat implementation's internet-based communication mechanisms, including supported Nostr integrations.

Implement only verified, compatible features.

The system should support:

- Compatible relay connections.
- Supported encrypted direct messages.
- Relay reconnection.
- Message deduplication.
- Secure key management.
- Configurable relay selection where appropriate.
- Clear connection and delivery status.

Do not assume that every Nostr client automatically supports every BitChat feature.

# 9. Unified Message Model

PrivCord must introduce or extend its internal message representation to support multiple protocols.

The normalized message model should accommodate:

| Field | Purpose |
|---|---|
| Internal message ID | PrivCord-local identifier |
| External message ID | Protocol-specific identifier |
| Protocol | Originating communication protocol |
| Sender identity | Protocol-specific sender |
| Recipient identity | Protocol-specific recipient |
| Conversation ID | Local conversation association |
| Message type | Text, image, audio, or other supported type |
| Content | Normalized message content |
| Timestamp | Message creation or reception time |
| Delivery status | Verified delivery state |
| Encryption status | Actual security state |
| Transport | Bluetooth, internet, or other transport |
| Protocol metadata | Adapter-specific information |
| Expiration | Optional message expiration |

The internal model must not require every external protocol to support every field.

Unsupported values must be represented explicitly rather than fabricated.

# 10. Capability Negotiation

Different protocols support different features.

PrivCord must dynamically determine available capabilities for each conversation.

Possible capabilities include:

- Text messaging.
- Public messaging.
- Private messaging.
- Image sharing.
- File sharing.
- Voice messages.
- Voice calls.
- Video calls.
- Delivery receipts.
- Read receipts.
- Typing indicators.
- Message editing.
- Message deletion.
- Group communication.
- Offline communication.
- Mesh relaying.

Unsupported features must be hidden or disabled.

For example, if a BitChat peer supports only text messaging, PrivCord must not display functional-looking voice call or file transfer buttons.

The application must not simulate successful delivery, read receipts, or other unsupported functionality.

# 11. Identity Management

## 11.1 Independent Protocol Identities

Each supported protocol must maintain its own identity by default.

For example:

- PrivCord identity.
- BitChat identity.
- Nostr identity.
- Future Matrix identity.

The system must not automatically reuse the same private key across unrelated protocols.

## 11.2 Identity Linking

Optional identity linking may be introduced later.

Requirements:

- Explicit user consent.
- Clear privacy implications.
- Cryptographic verification where possible.
- Ability to remove local identity associations.
- No automatic public disclosure of linked identities.

Display names alone must never be used to establish that two external identities belong to the same person.

## 11.3 Key Management

Private keys must:

- Be generated using secure randomness.
- Be stored using appropriate platform security mechanisms.
- Never appear in application logs.
- Never be transmitted to analytics services.
- Never be shared across incompatible protocols.
- Be protected against accidental exposure.
- Support appropriate recovery or export mechanisms where the protocol permits.

# 12. User Interface and User Experience

The interoperability feature must not make PrivCord unnecessarily complicated.

Users should not need technical knowledge of networking protocols to send a message.

## 12.1 Conversation Interface

Each external conversation should display:

- Contact name.
- External protocol.
- Connection availability.
- Communication transport.
- Actual encryption status.
- Supported conversation capabilities.

Example:

    Alex
    BitChat | Bluetooth Mesh
    End-to-end encrypted
    Nearby

Encryption labels must be based on verified session state.

## 12.2 Unified Inbox

PrivCord should provide a unified inbox containing native and external conversations.

Users should be able to filter by:

- All conversations.
- PrivCord.
- BitChat.
- Other enabled networks.
- Nearby devices.
- Offline-capable conversations.

Native and external conversations must remain logically isolated even when displayed together.

## 12.3 Nearby Devices

The nearby device interface should show discovered compatible peers.

It should indicate:

- Display name.
- Supported protocol.
- Availability.
- Verification status.
- Available communication capabilities.

Avoid presenting unreliable Bluetooth signal measurements as precise physical distance.

## 12.4 Interoperability Settings

Introduce a dedicated settings section for external protocols.

Users should be able to:

- Enable or disable individual protocols.
- Manage protocol-specific identities.
- View required permissions.
- Configure supported network options.
- Manage mesh participation.
- Review privacy implications.
- View protocol connection status.
- Access troubleshooting information.

Advanced configuration should remain hidden from ordinary users unless requested.

# 13. Security and Privacy Requirements

Security is a release-blocking requirement.

## 13.1 No Silent Security Downgrades

PrivCord must never silently:

- Switch encrypted communication to plaintext.
- Replace authenticated encryption with weaker protection.
- Route private messages through untrusted gateways.
- Share private keys with external services.
- Expose messages to another protocol.
- Change the recipient's verified identity.

When a secure connection cannot be established, the message must fail safely.

## 13.2 External Packet Validation

All external network data must be treated as untrusted.

Validate:

- Packet sizes.
- Packet structure.
- Protocol versions.
- Cryptographic signatures.
- Message identifiers.
- Fragment counts.
- Timestamps.
- Routing information.
- Content types.
- Metadata.
- Resource allocation requirements.

Malformed packets must not crash the application.

## 13.3 Abuse Prevention

Implement appropriate protections against:

- Message flooding.
- Replay attacks.
- Peer impersonation.
- Routing loops.
- Malicious fragmentation.
- Memory exhaustion.
- Battery exhaustion.
- Connection exhaustion.
- Malformed packet attacks.
- Unauthorized identity changes.
- Cross-protocol data leakage.

## 13.4 Metadata Privacy

Minimize unnecessary exposure of:

- Device identifiers.
- Contact relationships.
- Network addresses.
- Protocol identities.
- Location information.
- Communication patterns.

Document metadata that cannot be protected because of external protocol limitations.

## 13.5 Logging

Diagnostic logging must never expose:

- Private keys.
- Session secrets.
- Authentication tokens.
- Unencrypted private messages.
- Sensitive personal information.

Production logging must use appropriately sanitized diagnostic information.

# 14. Cross-Network Bridging

Cross-network bridging is separate from multi-protocol client support.

For example, allowing a PrivCord user to communicate independently with a BitChat user does not automatically mean a native PrivCord conversation can be relayed into BitChat.

Automatic bridging shall not be included in the initial release.

Future bridging may be considered only if:

- Users explicitly authorize it.
- All affected participants receive appropriate disclosure.
- Encryption boundaries are clearly communicated.
- Identity mapping is verified.
- Message loops are prevented.
- External protocol rules permit the operation.
- Privacy implications are documented.

A bridge that decrypts and re-encrypts messages must not be described as preserving uninterrupted end-to-end encryption between the original endpoints.

# 15. Performance Requirements

Interoperability must not significantly degrade existing PrivCord performance.

Measure and monitor:

- Application startup time.
- Message transmission latency.
- Message reception latency.
- Memory consumption.
- CPU utilization.
- Bluetooth discovery performance.
- Battery consumption.
- Background service reliability.
- Network usage.
- Database growth.
- Connection recovery time.

Establish baseline measurements using the current PrivCord implementation before adding interoperability.

Performance targets must be based on actual device testing rather than unsupported assumptions.

Implement:

- Adaptive discovery intervals.
- Bounded queues.
- Resource limits.
- Connection timeouts.
- Controlled retry mechanisms.
- Efficient packet processing.
- Background task coordination.

# 16. Platform Compatibility

The implementation must respect platform-specific limitations.

## Android

Investigate and handle:

- Bluetooth permissions.
- Nearby device permissions.
- Background execution restrictions.
- Foreground service requirements.
- Battery optimization.
- Bluetooth availability.
- Device manufacturer-specific restrictions.
- Application lifecycle changes.

## iOS

Where PrivCord supports or plans to support iOS, investigate:

- Core Bluetooth behavior.
- Background scanning limitations.
- Advertising restrictions.
- Application suspension.
- Background communication reliability.
- Platform permission requirements.

Do not claim identical Android and iOS capabilities unless demonstrated through testing.

# 17. Testing Requirements

Testing must be extensive and must include actual interoperability with official external clients.

A successful test between two PrivCord instances does not prove BitChat compatibility.

## 17.1 Unit Testing

Test:

- Packet serialization.
- Packet deserialization.
- Message normalization.
- Adapter lifecycle.
- Capability detection.
- Identity management.
- Encryption compatibility.
- Packet validation.
- Message deduplication.
- Error handling.
- Routing logic.

## 17.2 Integration Testing

Test the interaction between:

- Protocol Manager and adapters.
- Adapters and Bluetooth services.
- Adapters and message storage.
- Adapters and the unified inbox.
- Encryption and session management.
- Native and external communication services.
- Background services and application lifecycle.

## 17.3 Real-Device Interoperability Testing

| Test configuration | Required |
|---|---|
| PrivCord Android to official BitChat Android | Yes |
| Official BitChat Android to PrivCord Android | Yes |
| PrivCord Android to official BitChat iOS | Where hardware is available |
| Official BitChat iOS to PrivCord Android | Where hardware is available |
| PrivCord to PrivCord native messaging | Yes |
| PrivCord and BitChat with internet disabled | Yes |
| Multiple compatible devices | Yes |
| Multi-hop mesh communication | Where supported |
| Mixed native and external conversations | Yes |

Any unavailable test configuration must be explicitly reported as untested.

## 17.4 Network Condition Testing

Test:

- Airplane mode with Bluetooth enabled.
- No internet connection.
- Weak Bluetooth signal.
- Devices moving out of range.
- Devices returning to range.
- Interrupted connections.
- Repeated disconnections.
- Internet switching.
- Relay unavailability.
- Multiple simultaneous peers.
- Application restarts.
- Device restarts.
- Background operation.
- Permission revocation.

## 17.5 Security Testing

Conduct:

- Protocol fuzz testing.
- Malformed packet testing.
- Replay protection testing.
- Identity spoofing testing.
- Invalid signature testing.
- Session recovery testing.
- Message flooding testing.
- Oversized payload testing.
- Routing loop testing.
- Cross-protocol isolation testing.
- Dependency vulnerability scanning.
- Sensitive logging audits.

Do not expose real users or public networks to disruptive security tests. Use controlled test environments.

## 17.6 UI and Layout Testing

Test:

- Chat scrolling.
- Nested scrolling behavior.
- Keyboard appearance.
- Message input resizing.
- Long messages.
- Large conversation histories.
- Screen rotation.
- Different screen sizes.
- Small-screen layouts.
- Dark and light themes.
- Accessibility.
- Unsupported feature visibility.
- Connection state transitions.
- Protocol indicators.

Ensure scrolling inside a chat does not unintentionally scroll unrelated interface regions.

## 17.7 Regression Testing

Existing PrivCord functionality must remain operational.

Verify all existing supported features, including:

- Native messaging.
- Peer discovery.
- Encryption.
- Image sharing.
- Voice messaging.
- File transfers.
- Notifications.
- Conversation history.
- Settings.
- Background services.

Where a listed feature is not currently implemented, record it as not applicable rather than claiming successful testing.

# 18. Future Protocol Integrations

The architecture must allow additional adapters without requiring substantial modifications to the native messaging core.

| Protocol | Potential functionality | Priority |
|---|---|---|
| BitChat Mesh | Offline Bluetooth messaging | P0 |
| BitChat-compatible Nostr | Internet-based messaging | P1 |
| General Nostr | Decentralized messaging | P2 |
| Meshtastic | Long-range communication using external LoRa hardware | P3 |
| Matrix | Federated messaging | P3 |
| XMPP | Standards-based messaging | P4 |
| Briar | Peer-to-peer messaging | Research |
| SimpleX | Privacy-focused messaging | Research |
| Session | Decentralized messaging | Research |
| Signal | Restricted interoperability feasibility | Research only |
| WhatsApp | Authorized interoperability feasibility | Research only |

Every additional protocol must undergo an independent technical, security, licensing, and maintenance feasibility review.

Open-source availability alone does not guarantee interoperability.

# 19. Implementation Roadmap

## Phase 0 – Repository Audit and Stabilization

- Audit existing PrivCord architecture.
- Identify and resolve critical existing bugs.
- Establish performance baselines.
- Review security architecture.
- Document current messaging behavior.
- Verify BitChat protocol specifications.
- Establish interoperability test infrastructure.

## Phase 1 – Protocol Architecture

- Implement the Protocol Manager.
- Define adapter interfaces.
- Introduce protocol-specific identity management.
- Extend the internal message model.
- Implement capability negotiation.
- Introduce feature flags.
- Preserve native messaging compatibility.

## Phase 2 – BitChat Discovery and Public Messaging

- Implement compatible Bluetooth discovery.
- Discover official BitChat peers.
- Implement supported packet encoding and decoding.
- Enable compatible public messaging.
- Implement deduplication.
- Validate offline operation.
- Conduct real-device tests.

## Phase 3 – Encrypted Private Messaging

- Implement verified cryptographic compatibility.
- Establish authenticated sessions.
- Implement secure key storage.
- Add identity verification.
- Test replay protection.
- Validate encrypted bidirectional messaging.
- Complete a security review.

## Phase 4 – Mesh Routing and Reliability

- Implement compatible relay behavior.
- Prevent routing loops.
- Handle intermittent connections.
- Improve message reliability.
- Test multi-device scenarios.
- Optimize resource consumption.

## Phase 5 – Internet Interoperability

- Implement verified Nostr compatibility.
- Support compatible relay communication.
- Handle connection recovery.
- Manage protocol-specific identities.
- Prevent duplicate messages.
- Validate supported internet-based communication.

## Phase 6 – Production Hardening

- Conduct extensive regression testing.
- Complete security testing.
- Optimize battery usage.
- Resolve UI and layout issues.
- Complete documentation.
- Validate release readiness.
- Introduce staged rollout.

## Phase 7 – Additional Protocols

Evaluate Meshtastic, Matrix, XMPP, and other compatible networks individually.

Do not begin multiple major integrations simultaneously before the first integration is stable.

# 20. Success Metrics

The following are proposed engineering acceptance targets, subject to validation against hardware and protocol limitations.

| Metric | Target |
|---|---|
| Native messaging regression tests | 100% pass |
| Critical security vulnerabilities | Zero unresolved |
| High-severity security vulnerabilities | Zero unresolved before production release |
| Controlled direct text delivery | At least 99% across 1,000 eligible test messages |
| Duplicate messages displayed | Zero in controlled deduplication tests |
| Silent encryption downgrades | Zero |
| Cross-protocol private key leakage | Zero |
| Malformed packet crashes | Zero in defined fuzz test suite |
| Protocol isolation tests | 100% pass |
| Verified external client interoperability | Mandatory |
| Unsupported features presented as functional | Zero |
| Unresolved critical UI bugs | Zero |

Delivery measurements must clearly define connectivity conditions, timeouts, message eligibility, and failure classifications.

Battery and latency targets must be established after baseline measurements.

# 21. Release Acceptance Criteria

The initial interoperability release shall be considered complete only when:

1. PrivCord can discover compatible official BitChat devices.
2. PrivCord can exchange supported public messages bidirectionally with unmodified BitChat clients.
3. Supported offline communication works without internet access.
4. Private messaging is released only if cryptographic compatibility and security are verified.
5. Existing native PrivCord functionality remains operational.
6. External protocols can be independently enabled and disabled.
7. Unsupported features are correctly hidden or disabled.
8. External packet validation is implemented.
9. Protocol identities are securely isolated.
10. No silent encryption downgrade is possible.
11. Real-device interoperability tests have been completed.
12. Critical security and regression issues have been resolved.
13. Known limitations are documented.
14. Users can clearly distinguish native and external conversations.
15. The integration can be disabled without affecting native communication.

# 22. Development Agent Instructions

The development agent must follow these instructions throughout implementation:

- Inspect the complete repository before making architectural decisions.
- Follow existing coding conventions.
- Preserve working functionality.
- Avoid unnecessary rewrites.
- Verify external protocols against official source code.
- Do not invent protocol specifications.
- Do not use mock implementations as substitutes for production functionality.
- Do not claim that simulated tests prove real-device compatibility.
- Do not introduce unnecessary paid APIs.
- Do not introduce mandatory centralized infrastructure.
- Do not hardcode credentials or private keys.
- Do not disable security checks to make tests pass.
- Do not weaken existing encryption.
- Do not ignore failing tests.
- Do not silently remove existing features.
- Do not introduce placeholder UI for unsupported functionality.
- Do not mark incomplete features as completed.
- Do not merge changes with unresolved release-blocking failures.

Use small, reviewable pull requests organized by implementation phase.

Each pull request must contain:

- Clear description of changes.
- Architectural justification.
- Security implications.
- Tests added or modified.
- Actual test results.
- Known limitations.
- Performance implications.
- Rollback instructions where applicable.

Major architectural changes must be documented before implementation.

# 23. Required Deliverables

The development agent must produce:

1. Existing PrivCord architecture audit.
2. BitChat protocol compatibility assessment.
3. Dependency and licensing assessment.
4. Interoperability architecture documentation.
5. Protocol adapter implementation.
6. BitChat compatibility implementation.
7. Updated user interface.
8. Protocol-specific identity management.
9. Automated unit tests.
10. Integration tests.
11. Real-device interoperability test reports.
12. Security assessment.
13. Performance and battery consumption reports.
14. Regression test reports.
15. User-facing documentation.
16. Developer documentation for future adapters.
17. Known limitations and unsupported features.
18. Release readiness report.

# 24. Risk Assessment

| Risk | Severity | Mitigation |
|---|---|---|
| External protocol changes | High | Versioned adapters and compatibility tests |
| Encryption incompatibility | Critical | Verified implementation and security review |
| Cross-protocol identity leakage | Critical | Independent identities and explicit consent |
| Malicious external packets | Critical | Strict validation and resource limits |
| Bluetooth resource conflicts | High | Centralized resource coordination |
| Battery drain | High | Adaptive discovery and profiling |
| Android background restrictions | High | Platform-compliant lifecycle management |
| iOS interoperability limitations | High | Physical-device testing |
| Native messaging regressions | Critical | Automated regression testing |
| Feature mismatch | Medium | Capability negotiation |
| External network abuse | High | Rate limits and bounded queues |
| Licensing conflicts | High | Dependency and license review |
| Long-term maintenance burden | High | Modular adapters and documented contracts |

# 25. Long-Term Product Direction

PrivCord should gradually evolve from a standalone messaging application into a universal decentralized communication client.

Its competitive advantage should come from combining:

- Native private communication.
- Offline Bluetooth messaging.
- Decentralized internet communication.
- External protocol compatibility.
- Optional long-range radio communication.
- Independent identity management.
- Transparent security guarantees.
- Unified communication experience.
- Modular and extensible architecture.

The objective is not to copy competing applications.

The objective is to enable communication across independent networks while preserving user choice, privacy, security, and reliability.

# 26. Final Implementation Directive

Begin with Phase 0.

Audit the existing PrivCord repository and the current official BitChat implementations. Determine the exact technical requirements, architectural changes, security implications, and real-device testing requirements.

Produce a verified implementation plan and proceed incrementally.

Prioritize security, reliability, maintainability, and actual interoperability over feature quantity or development speed.

Do not declare the integration production-ready until all applicable release acceptance criteria have been satisfied.