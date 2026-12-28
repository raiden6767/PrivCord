# PRD 002 – PrivCord Adaptive Communication Engine

**Project:** PrivCord\
**Version:** 1.0\
**Priority:** High\
**Dependency:** PRD 001 – Universal Messaging Interoperability

## 1. Executive Summary

PrivCord shall introduce an Adaptive Communication Engine capable of dynamically selecting, managing, and switching between supported communication transports.

Users should be able to communicate without manually deciding whether to use Bluetooth, Wi-Fi, the internet, or a decentralized network.

The application must automatically determine the most appropriate available communication path while respecting security, privacy, user preferences, and recipient capabilities.

## 2. Product Objectives

- Reduce dependence on any single communication infrastructure.
- Maintain communication during internet outages wherever an alternative path exists.
- Automatically recover from connection failures.
- Improve message delivery reliability.
- Support direct and multi-hop communication.
- Minimize battery consumption.
- Preserve end-to-end encryption.
- Integrate with the Universal Messaging Interoperability Layer.
- Eliminate unnecessary technical complexity for ordinary users.

## 3. Supported Communication Transports

The architecture must accommodate the following transports:

| Transport | Purpose | Priority |
|---|---|---|
| Bluetooth Low Energy | Nearby offline communication | P0 |
| Existing PrivCord transport | Native communication | P0 |
| Internet P2P | Remote direct communication | P1 |
| Local Wi-Fi | High-speed local communication | P1 |
| Wi-Fi Direct | Offline device-to-device communication | P1 |
| Bluetooth Mesh | Multi-hop offline communication | P1 |
| Decentralized relays | Remote message delivery | P2 |
| Local network discovery | Discover nearby network peers | P2 |
| Wi-Fi Aware | Infrastructure-independent discovery | P2 |
| LoRa/Meshtastic | Long-range communication with external hardware | P3 |
| USB networking | Specialized direct communication | Research |
| SMS | Optional emergency fallback | Research |

Support must depend on verified operating system capabilities, hardware availability, protocol compatibility, and security requirements.

Do not introduce simulated or nonfunctional transports.

## 4. System Architecture

    PrivCord Application
             |
      Unified Messaging Core
             |
      Adaptive Communication Engine
             |
      Intelligent Transport Manager
             |
      +-- Bluetooth
      +-- Bluetooth Mesh
      +-- Wi-Fi Direct
      +-- Local Wi-Fi
      +-- Internet P2P
      +-- Decentralized Relays
      +-- External Protocol Adapters
      +-- Future Radio Transports

The transport layer and protocol layer must remain logically separate.

A messaging protocol determines how communication is formatted, authenticated, and encrypted.

A transport determines how compatible data travels between devices.

Not every protocol can operate over every transport.

## 5. Intelligent Transport Selection

The engine must evaluate available communication paths using:

- Recipient reachability.
- Protocol compatibility.
- Encryption guarantees.
- Connection stability.
- Estimated latency.
- Available bandwidth.
- Battery consumption.
- Network congestion.
- Data consumption.
- User preferences.
- Message size.
- Transport permissions.
- Background execution restrictions.

Security requirements must act as mandatory eligibility constraints rather than optional scoring factors.

An insecure transport must never be selected merely because it is faster.

The selection algorithm should initially use deterministic, explainable rules.

Do not introduce AI models or external AI APIs for routine transport selection.

## 6. Automatic Transport Switching

PrivCord should automatically switch between eligible transports when communication conditions change.

Example scenarios:

### Scenario A: Internet Failure

Two users communicate through an internet-based connection.

The internet becomes unavailable.

If the recipient is reachable through a compatible local transport, PrivCord automatically attempts to continue communication using that transport.

### Scenario B: Leaving Bluetooth Range

Two users communicate through Bluetooth.

One user moves out of range.

If a compatible internet-based route exists, PrivCord attempts to establish it.

### Scenario C: Large Media Transfer

Two nearby users communicate through Bluetooth.

One sends a large video.

PrivCord may negotiate a compatible higher-bandwidth local transport.

### Scenario D: No Available Route

A user sends a message when the recipient is unreachable.

PrivCord securely queues the message and retries when an eligible route becomes available.

Transport switching must not change the intended recipient, expose plaintext, or silently weaken encryption.

## 7. Unified Message Delivery Engine

Introduce a transport-independent message delivery mechanism.

Each message should have:

- Globally unique or appropriately namespaced identifier.
- Recipient identity.
- Originating protocol.
- Creation timestamp.
- Delivery state.
- Expiration policy.
- Retry state.
- Encryption requirements.
- Eligible transport list.
- Delivery acknowledgment information.

The delivery engine must support:

- Message deduplication.
- Persistent outbound queues.
- Controlled retries.
- Delivery acknowledgment.
- Interrupted transfer recovery.
- Message ordering where supported.
- Cancellation of pending messages.
- Expiration of undelivered messages.

A message must not appear multiple times merely because it was transmitted over multiple transports.

## 8. Store-and-Forward Communication

PrivCord should support optional encrypted store-and-forward communication.

Intermediate devices may temporarily retain eligible encrypted messages and forward them when a suitable route becomes available.

Example:

    Device A
       |
    Device B stores encrypted message
       |
    Device B moves into range of Device C
       |
    Device C receives the message

Requirements:

- Intermediate devices must not access private message contents.
- Stored messages must have expiration limits.
- Storage consumption must be bounded.
- Forwarding must respect user consent.
- Routing loops must be prevented.
- Duplicate packets must be discarded.
- Relay participation must be configurable.
- Untrusted packets must be validated.
- Forwarding must not expose unnecessary identity information.

External protocol messages must only be forwarded according to their verified protocol rules.

Do not assume that every external protocol supports delayed delivery.

## 9. Mesh Network Optimization

Implement efficient mesh communication where supported.

The system should accommodate:

- Dynamic peer discovery.
- Multi-hop communication.
- Neighbor availability tracking.
- Route expiration.
- Packet deduplication.
- Congestion management.
- Hop limits.
- Adaptive discovery intervals.
- Network recovery.
- Bounded routing tables.
- Controlled retransmission.

Avoid uncontrolled broadcasting and excessive packet flooding.

Do not expose precise user locations through network topology information.

## 10. Intelligent Media Transfer

The communication engine must distinguish between different payload types.

| Payload | Preferred behavior |
|---|---|
| Text | Low-latency eligible transport |
| Delivery acknowledgment | Minimal overhead |
| Voice message | Reliable transport with suitable bandwidth |
| Image | Compatible higher-bandwidth transport where available |
| Large file | High-bandwidth transport with resumable transfer |
| Live voice | Low-latency stable transport |
| Live video | High-bandwidth stable transport |

These are preferences, not guaranteed capabilities.

Media transfers should support:

- Chunked transmission.
- Integrity verification.
- Interrupted transfer recovery.
- Progress reporting.
- Transfer cancellation.
- Duplicate chunk detection.
- Configurable file size limits.
- Safe temporary storage cleanup.

Do not automatically compress or modify original files without an appropriate user setting.

## 11. Communication Modes

Provide understandable communication preferences.

### Automatic Mode

PrivCord selects the best eligible communication path automatically.

### Offline Only

Use supported local and offline transports without internet-based relays.

### Internet Only

Use eligible internet-based transports.

### Battery Saver

Reduce background discovery, relay participation, and nonessential communication activity.

### Privacy Priority

Restrict communication to routes satisfying the user's stricter privacy requirements.

### Performance Priority

Prefer faster eligible transports without weakening security.

Advanced transport configuration should remain optional.

## 12. Emergency Communication Mode

Introduce an optional emergency-oriented communication mode.

Potential capabilities:

- Nearby peer discovery.
- Short offline messages.
- User-initiated distress messages.
- Optional location sharing.
- Prioritized message queues.
- Controlled mesh forwarding.
- Low-bandwidth communication.
- Battery-conscious operation.

Emergency messages must not automatically expose the user's location or identity without authorization.

The interface must clearly distinguish:

- Message queued.
- Message transmitted.
- Message acknowledged.
- Delivery unknown.

PrivCord must not claim to replace emergency services or guarantee emergency message delivery.

SMS or cellular fallback must require appropriate permissions, platform support, and explicit user authorization.

## 13. Connection Recovery

The system must recover gracefully from:

- Internet outages.
- Bluetooth disconnections.
- Wi-Fi disconnections.
- Relay failures.
- Device restarts.
- Application restarts.
- Background suspension.
- Network changes.
- Permission revocation.
- Temporary recipient unavailability.
- Interrupted media transfers.

Implement exponential backoff with jitter where appropriate.

Retries must be bounded and must not create excessive battery consumption or network traffic.

## 14. User Interface Requirements

The communication system must remain simple.

Ordinary users should not need to understand routing algorithms or transport protocols.

Conversation indicators may include:

- Connected.
- Nearby.
- Offline.
- Connecting.
- Waiting for connection.
- Message queued.
- Delivery confirmed.
- Delivery unavailable.

An optional connection details panel may display:

- Active transport.
- Available alternative transports.
- Protocol.
- Encryption status.
- Connection quality.
- Pending messages.
- Relay participation.
- Last successful connection.

Avoid displaying misleading signal strength, distance, latency, or delivery information.

## 15. Network Diagnostics

Introduce a local diagnostics interface for advanced users and developers.

It should display:

- Active transports.
- Discovered peers.
- Connection failures.
- Message queue statistics.
- Transport switching events.
- Delivery latency.
- Packet retransmission statistics.
- Duplicate packet statistics.
- Memory consumption.
- Battery-related measurements.
- Transfer failures.
- Permission status.

Diagnostic logs must be sanitized.

Users must explicitly authorize exporting diagnostic information.

Private message contents, cryptographic secrets, and authentication credentials must never be included.

## 16. Security Requirements

Security must remain independent of transport selection.

The engine must prevent:

- Silent encryption downgrades.
- Transport downgrade attacks.
- Recipient impersonation.
- Unauthorized route substitution.
- Replay attacks.
- Malicious packet forwarding.
- Cross-protocol data leakage.
- Unauthorized identity linking.
- Message modification.
- Resource exhaustion.
- Uncontrolled network flooding.
- Malicious transport advertisements.

Cryptographic sessions must be securely maintained or re-established when switching transports.

Do not assume that cryptographic session state can be transferred between incompatible protocols.

All inbound network data must be treated as untrusted.

## 17. Battery and Resource Optimization

Implement:

- Adaptive Bluetooth scanning.
- Event-driven discovery where available.
- Controlled background execution.
- Bounded message queues.
- Bounded routing tables.
- Connection reuse.
- Efficient packet serialization.
- Adaptive retry intervals.
- Configurable relay participation.
- Automatic cleanup of expired messages.
- Resource-aware media transfers.

Measure actual battery consumption on physical devices.

Compare performance against the existing PrivCord implementation.

Do not rely exclusively on emulator measurements.

## 18. Platform Restrictions

Audit supported operating systems before implementation.

Investigate:

- Android Bluetooth permissions.
- Android foreground service requirements.
- Background execution restrictions.
- Wi-Fi Direct support.
- Wi-Fi Aware hardware support.
- Manufacturer-specific battery restrictions.
- iOS Bluetooth background limitations.
- iOS peer-to-peer networking restrictions.
- Desktop networking capabilities where applicable.

Unsupported transports must be hidden or explicitly marked unavailable.

Do not bypass operating system security restrictions.

## 19. Testing Requirements

### Automated Testing

Test:

- Transport selection.
- Transport eligibility.
- Message queue persistence.
- Retry behavior.
- Message deduplication.
- Transport switching.
- Session recovery.
- Transfer integrity.
- Packet expiration.
- Routing loops.
- Error handling.
- Resource limits.

### Physical Device Testing

Test using multiple actual devices.

Required scenarios:

- Internet disconnected during active messaging.
- Bluetooth disconnected during active messaging.
- Wi-Fi disconnected during media transfer.
- Devices moving in and out of communication range.
- Switching between mobile data and Wi-Fi.
- Simultaneous native and external conversations.
- Three-device mesh communication.
- Four-device mesh communication.
- Application backgrounding.
- Device screen locking.
- Application restart.
- Device restart.
- Battery saver mode.
- Permission revocation.
- Extended offline operation.

### Stress Testing

Conduct controlled tests involving:

- Thousands of messages.
- Multiple simultaneous conversations.
- Repeated transport switching.
- Large message queues.
- Large media transfers.
- High peer counts.
- Weak network conditions.
- Long-duration background operation.
- Duplicate packets.
- Malformed packets.
- Unexpected disconnections.

### Security Testing

Test:

- Downgrade attacks.
- Invalid authentication.
- Replay attempts.
- Identity substitution.
- Malformed routing information.
- Queue exhaustion.
- Relay abuse.
- Cross-protocol isolation.
- Sensitive information leakage.

### Regression Testing

All existing PrivCord features must remain functional.

Run the complete existing test suite after every major implementation phase.

## 20. Proposed Acceptance Targets

| Metric | Target |
|---|---|
| Native messaging regression tests | 100% pass |
| Eligible controlled text delivery | At least 99% |
| Duplicate messages displayed | Zero |
| Silent security downgrades | Zero |
| Lost persisted messages during normal restart tests | Zero |
| Critical security vulnerabilities | Zero unresolved |
| Cross-protocol data leakage | Zero |
| Corrupted completed media transfers | Zero |
| Transport switching recovery | Measured against defined test conditions |
| Battery consumption | Within validated device-specific budgets |

These targets must be evaluated using documented test environments.

Do not claim universal delivery reliability when no communication path exists.

## 21. Implementation Roadmap

### Phase 0 – Architecture Audit

- Inspect the latest PrivCord repository.
- Review PRD 001 implementation status.
- Identify existing transport abstractions.
- Establish performance baselines.
- Identify platform limitations.
- Review security boundaries.

### Phase 1 – Transport Abstraction

- Implement a common transport interface.
- Integrate existing transports.
- Implement transport capability reporting.
- Introduce lifecycle management.
- Preserve existing functionality.

### Phase 2 – Adaptive Selection

- Implement transport eligibility rules.
- Implement deterministic route selection.
- Introduce communication preferences.
- Implement connection health monitoring.

### Phase 3 – Reliable Delivery

- Implement persistent message queues.
- Implement controlled retries.
- Implement deduplication.
- Implement connection recovery.
- Validate transport switching.

### Phase 4 – Additional Local Transports

- Investigate Wi-Fi Direct.
- Investigate local Wi-Fi communication.
- Investigate Wi-Fi Aware.
- Implement verified compatible transports.
- Conduct physical-device tests.

### Phase 5 – Mesh and Delayed Delivery

- Implement supported multi-hop communication.
- Implement optional store-and-forward.
- Introduce resource limits.
- Validate privacy and security boundaries.

### Phase 6 – Media Optimization

- Implement compatible high-bandwidth transport selection.
- Improve interrupted transfer recovery.
- Implement transfer integrity validation.
- Conduct large-file testing.

### Phase 7 – Production Hardening

- Run extensive security tests.
- Conduct battery profiling.
- Conduct long-duration reliability testing.
- Resolve regressions.
- Complete documentation.
- Prepare staged release.

## 22. Development Agent Instructions

The development agent must:

1. Inspect the current repository before modifying code.
2. Review the previous interoperability PRD.
3. Identify existing implementations to avoid duplicate functionality.
4. Preserve all working native features.
5. Avoid unnecessary architectural rewrites.
6. Implement features through small, reviewable pull requests.
7. Add automated tests for every major change.
8. Test on actual devices wherever available.
9. Record complete test results.
10. Clearly report unavailable hardware or testing environments.
11. Fix discovered regressions before merging affected changes.
12. Avoid paid APIs and unnecessary cloud dependencies.
13. Never weaken encryption to improve connectivity.
14. Never fabricate test results.
15. Never claim unsupported platform capabilities.
16. Never introduce nonfunctional placeholder features.
17. Document all architectural decisions.
18. Maintain backward compatibility where practical.
19. Introduce feature flags for experimental transports.
20. Provide rollback instructions.

## 23. Required Deliverables

- Architecture audit.
- Transport compatibility matrix.
- Adaptive Communication Engine.
- Transport Manager.
- Persistent message delivery engine.
- Connection recovery implementation.
- Supported mesh communication implementation.
- Media transfer improvements.
- Communication preferences interface.
- Network diagnostics interface.
- Automated test suite.
- Physical-device test reports.
- Security assessment.
- Battery and performance benchmarks.
- Developer documentation.
- Known limitations.
- Release readiness report.

## 24. Final Implementation Directive

Begin by auditing the latest PrivCord codebase and determining which requirements are already implemented.

Do not duplicate existing functionality.

Build a secure, transport-independent communication architecture that automatically adapts to changing network conditions.

The objective is not to support the largest possible number of transports. The objective is to provide the most reliable communication experience possible using available, compatible, and secure transports.

Prioritize actual reliability over marketing claims.