# PRD 003 – PrivCord Distributed Network Infrastructure

**Project:** PrivCord
**Version:** 1.0
**Priority:** High
**Status:** Proposed
**Dependencies:**
- PRD 001 – Universal Messaging Interoperability
- PRD 002 – Adaptive Communication Engine

---

## 1. Executive Summary

PrivCord shall introduce a distributed network infrastructure capable of operating across independently managed nodes, decentralized relays, direct peer-to-peer connections, and community-operated infrastructure.

The system must reduce dependence on centralized servers while improving communication availability, resilience, scalability, and user autonomy.

PrivCord must support communication even when individual infrastructure providers become unavailable, provided an alternative compatible communication path exists.

Users must not be required to operate their own servers or understand decentralized networking to use the application.

## 2. Product Vision

Build a communication network that does not depend on a single company, server, hosting provider, or infrastructure operator.

PrivCord should eventually support:

- Direct device-to-device communication.
- Decentralized peer discovery.
- Community-operated relay nodes.
- Self-hosted infrastructure.
- Encrypted delayed message delivery.
- Distributed network discovery.
- Independent infrastructure operators.
- Local networks operating without internet access.
- Automatic infrastructure failover.
- External decentralized network interoperability.

PrivCord should remain usable even if its original infrastructure operator ceases operating, subject to the availability of alternative nodes and communication paths.

## 3. Problem Statement

Traditional messaging applications frequently depend on centralized infrastructure for:

- User registration.
- Authentication.
- Contact discovery.
- Message routing.
- Offline message storage.
- Notifications.
- Media delivery.
- Connection establishment.

This introduces several risks:

- Single points of failure.
- Infrastructure outages.
- Increasing hosting costs.
- Centralized metadata collection.
- Dependence on commercial providers.
- Limited user control.
- Difficulties operating during network disruptions.
- Service discontinuation.

PrivCord must progressively reduce these dependencies without sacrificing usability or security.

## 4. Core Design Principles

The distributed infrastructure must follow these principles:

1. Direct communication whenever practical.
2. End-to-end encryption independent of infrastructure operators.
3. No mandatory single infrastructure provider.
4. Independent node operation.
5. Minimal metadata collection.
6. Explicit user consent for resource sharing.
7. Secure and authenticated network discovery.
8. Compatibility with existing PrivCord clients.
9. Graceful degradation during infrastructure failures.
10. No mandatory cryptocurrency, blockchain, or token system.

Decentralization must solve measurable engineering problems rather than serve as a marketing feature.

## 5. Mandatory Pre-Implementation Audit

Before modifying the codebase, inspect the latest PrivCord repository.

Identify:

- Existing server infrastructure.
- Current peer-to-peer implementation.
- Existing signaling mechanisms.
- Existing relay services.
- Authentication architecture.
- Identity management.
- NAT traversal mechanisms.
- Message delivery infrastructure.
- Offline message storage.
- Push notification dependencies.
- Existing database dependencies.
- Existing hosting requirements.
- Current operating costs.
- Existing protocol adapters.
- Current transport abstractions.
- Existing security boundaries.
- Current test infrastructure.

Review the implementation status of PRD 001 and PRD 002.

Do not assume that previously proposed requirements have already been implemented.

Produce a dependency map identifying which PrivCord features currently require centralized services.

Classify every dependency as:

- Essential.
- Replaceable.
- Optional.
- Redundant.
- Platform-imposed.

Reuse existing functionality wherever practical.

## 6. Proposed Network Architecture

    PrivCord Clients
           |
    Adaptive Communication Engine
           |
    Distributed Network Manager
           |
           +-- Direct P2P Connections
           |
           +-- Peer Discovery Network
           |
           +-- Bootstrap Nodes
           |
           +-- Community Relay Nodes
           |
           +-- Encrypted Mailbox Nodes
           |
           +-- NAT Traversal Services
           |
           +-- Self-Hosted Private Nodes
           |
           +-- External Protocol Networks

The architecture must remain modular.

The failure of one network component must not automatically disable unrelated communication capabilities.

## 7. Network Node Types

PrivCord shall support multiple logical node roles.

| Node type | Responsibility |
|---|---|
| Client node | Ordinary PrivCord user device |
| Bootstrap node | Helps clients discover the network |
| Discovery node | Supports peer discovery |
| Relay node | Forwards eligible encrypted traffic |
| Mailbox node | Temporarily stores encrypted messages |
| Signaling node | Assists compatible connection establishment |
| NAT traversal node | Assists connections across restricted networks |
| Private node | Infrastructure restricted to authorized users |
| Community node | Independently operated public infrastructure |
| Hybrid node | Performs multiple compatible roles |

Node roles may share an implementation where appropriate.

Avoid creating separate services unnecessarily.

## 8. Direct Peer-to-Peer Communication

Direct communication should be preferred when it satisfies security, reliability, and user privacy requirements.

The system must support:

- Authenticated peer connections.
- Secure connection establishment.
- Connection reuse.
- Peer capability discovery.
- Connection health monitoring.
- Automatic reconnection.
- Compatible NAT traversal.
- Direct encrypted message transmission.
- Direct media transfers.
- Connection migration where supported.

Evaluate existing technologies such as:

- libp2p.
- WebRTC.
- QUIC.
- Noise Protocol Framework.
- Existing PrivCord networking components.

These are candidate technologies, not mandatory dependencies.

Select technologies based on verified compatibility, maintenance quality, security, licensing, and platform support.

## 9. Decentralized Peer Discovery

PrivCord must reduce dependence on a single centralized discovery service.

Investigate suitable discovery mechanisms:

- Distributed Hash Tables.
- Kademlia-based discovery.
- Local network discovery.
- Multicast DNS.
- Bluetooth discovery.
- Trusted peer exchange.
- Signed discovery records.
- Configurable bootstrap nodes.
- Protocol-specific discovery mechanisms.

The selected architecture must support:

- Peer identity verification.
- Expiration of stale discovery records.
- Multiple discovery sources.
- Resistance to malicious advertisements.
- Bounded discovery queries.
- Discovery recovery after network interruptions.

Discovery records must not contain unnecessary personal information.

Do not publish private contact lists or sensitive user identifiers to publicly accessible discovery networks.

## 10. Bootstrap Infrastructure

New clients require a mechanism to discover existing network participants.

PrivCord must support multiple independently operated bootstrap nodes.

Requirements:

- Configurable bootstrap addresses.
- Signed or otherwise authenticated bootstrap configurations.
- Multiple fallback nodes.
- Automatic retry.
- Cached known peers.
- User-defined bootstrap nodes.
- Private network bootstrap configurations.
- Safe handling of unavailable nodes.

The failure of one bootstrap node must not prevent network access when alternatives remain available.

Do not hardcode a single permanent bootstrap server as the only discovery mechanism.

Document the limitations of first-time network access when no bootstrap or known peer is reachable.

## 11. Community-Operated Relay Nodes

PrivCord should allow individuals, organizations, and communities to operate compatible relay nodes.

Relay nodes may assist communication when direct peer connections are unavailable.

Requirements:

- Forward encrypted traffic without accessing private message contents.
- Authenticate eligible connections.
- Enforce configurable resource limits.
- Support connection timeouts.
- Prevent uncontrolled retransmission.
- Apply rate limits.
- Reject malformed traffic.
- Report supported capabilities.
- Support graceful shutdown.
- Maintain minimal operational logs.
- Support version compatibility.

Relay nodes must not possess user private keys.

Operators must not be able to decrypt end-to-end encrypted messages merely because traffic passes through their infrastructure.

Document metadata that relay operators may still observe.

## 12. Encrypted Mailbox Infrastructure

Introduce optional distributed mailbox nodes for delayed message delivery.

When a recipient is unavailable, an eligible sender may upload an encrypted message to an authorized mailbox node.

The recipient retrieves the message when connectivity becomes available.

    Sender
       |
    Encrypted Message
       |
    Authorized Mailbox Node
       |
    Recipient Reconnects
       |
    Encrypted Message Retrieved
       |
    Recipient Decrypts Locally

Requirements:

- End-to-end encrypted message payloads.
- Authenticated message retrieval.
- Message expiration.
- Configurable retention periods.
- Storage quotas.
- Duplicate detection.
- Delivery acknowledgment.
- Replay protection.
- Secure deletion procedures.
- Abuse prevention.
- Optional mailbox redundancy.

Mailbox nodes must not require access to message plaintext.

The architecture must distinguish mailbox acceptance from actual recipient delivery.

Do not claim that deleting a message from one node guarantees deletion from every previously authorized storage location.

## 13. Distributed Message Redundancy

Where appropriate, PrivCord may distribute encrypted messages across multiple authorized mailbox nodes to improve availability.

Requirements:

- Configurable replication limits.
- Consistent message identifiers.
- Duplicate suppression.
- Independent node selection.
- Expiration enforcement.
- Storage efficiency.
- Delivery state reconciliation.
- User-controlled privacy preferences.

Redundancy must not be unlimited.

Increasing the number of infrastructure operators that receive message metadata may reduce privacy.

The system must balance availability against metadata exposure.

## 14. NAT Traversal and Connection Establishment

Many users operate behind:

- Home routers.
- Carrier-grade NAT.
- Enterprise firewalls.
- Restricted mobile networks.
- Public Wi-Fi networks.

PrivCord must investigate compatible connection establishment mechanisms.

Potential technologies include:

- STUN.
- TURN.
- ICE.
- UDP hole punching.
- TCP hole punching.
- Existing peer-to-peer relay mechanisms.
- libp2p AutoNAT and relay mechanisms.

Use direct connections where practical.

Use authorized relay infrastructure when direct connections cannot be established.

Do not claim that peer-to-peer connections will succeed across every network configuration.

Do not bypass network security policies or operating system restrictions.

## 15. Intelligent Node Selection

PrivCord must automatically select suitable infrastructure nodes.

Selection criteria should include:

- Node availability.
- Protocol compatibility.
- Authentication status.
- Connection latency.
- Observed reliability.
- Supported capabilities.
- Resource availability.
- User trust preferences.
- Privacy requirements.
- Network diversity.
- Previous connection failures.

Security eligibility must be evaluated before performance scoring.

Avoid selecting nodes solely because they advertise high performance.

Node advertisements and self-reported statistics must be treated as untrusted.

Implement deterministic selection before considering more complex optimization algorithms.

No external AI service is required for node selection.

## 16. Infrastructure Failover

PrivCord must automatically recover from infrastructure failures where alternatives exist.

Required scenarios:

### Scenario A – Bootstrap Failure

The primary bootstrap node becomes unavailable.

The client attempts another authorized bootstrap node or uses previously discovered peers.

### Scenario B – Relay Failure

An active relay disconnects.

The communication engine attempts an eligible alternative route.

### Scenario C – Mailbox Failure

A mailbox node becomes unavailable.

The client attempts another authorized mailbox or retries according to the configured delivery policy.

### Scenario D – Central Infrastructure Outage

PrivCord-operated infrastructure becomes unavailable.

Existing compatible direct connections and independent infrastructure should remain usable.

### Scenario E – Complete Internet Outage

Internet-based infrastructure becomes unreachable.

Supported offline communication continues through available local transports.

Failover must not silently weaken encryption or change the intended recipient.

## 17. Self-Hosted PrivCord Nodes

Provide a supported method for users to operate their own PrivCord infrastructure.

Potential deployment environments:

- Linux servers.
- Windows systems where supported.
- Docker containers.
- Raspberry Pi devices.
- Home servers.
- Virtual private servers.
- Community infrastructure.
- Organization-managed networks.

The initial release should prioritize a small number of well-tested deployment environments.

### Deployment Requirements

Provide:

- Installation instructions.
- Configuration documentation.
- Secure default settings.
- Persistent configuration.
- Health monitoring.
- Upgrade procedures.
- Backup instructions.
- Resource requirements.
- Troubleshooting documentation.
- Uninstallation procedures.

Where practical, provide:

- Docker images.
- Docker Compose configurations.
- Linux service definitions.
- Command-line administration tools.

Do not require paid cloud services for self-hosting.

Infrastructure operation may still incur hardware, electricity, bandwidth, or hosting costs.

## 18. Private PrivCord Networks

Allow authorized groups to operate isolated PrivCord networks.

Potential use cases:

- Colleges.
- Offices.
- Families.
- Local communities.
- Events.
- Research environments.
- Organizations.
- Remote locations.

Private networks should support:

- Custom bootstrap nodes.
- Authorized infrastructure.
- Configurable membership.
- Independent network identifiers.
- Restricted peer discovery.
- Optional access credentials.
- Local network operation.
- Independent resource policies.

Private network participation must not automatically expose users to the public PrivCord network.

Cross-network communication must require explicit authorization and verified compatibility.

## 19. Mobile Devices as Network Participants

Mobile devices may optionally contribute limited networking resources.

Potential capabilities:

- Local mesh forwarding.
- Temporary encrypted packet storage.
- Nearby peer discovery.
- Short-lived relay participation.
- Opportunistic message forwarding.

Mobile devices must not automatically become unrestricted public internet relay servers.

Resource contribution must require appropriate user consent.

Provide controls for:

- Battery usage.
- Mobile data consumption.
- Storage allocation.
- Background activity.
- Relay participation.
- Charging-only operation.
- Wi-Fi-only operation.

Mobile node participation must respect operating system restrictions.

## 20. Network Participation Modes

PrivCord should offer understandable infrastructure preferences.

| Mode | Behavior |
|---|---|
| Standard | Automatically uses eligible infrastructure |
| Direct Only | Avoids application-level relay nodes |
| Trusted Infrastructure | Uses explicitly authorized nodes |
| Community Participant | Contributes selected resources with consent |
| Private Network | Uses configured private infrastructure |
| Offline Only | Uses supported local communication |
| Battery Saver | Restricts nonessential network participation |

The default mode should prioritize secure communication without requiring technical configuration.

Advanced settings must remain optional.

## 21. Node Authentication and Identity

Every infrastructure node must have an appropriate cryptographic identity.

Requirements:

- Secure key generation.
- Authenticated node connections.
- Signed capability advertisements where appropriate.
- Node identity verification.
- Key rotation procedures.
- Revocation mechanisms where supported.
- Secure private key storage.
- Protection against identity substitution.

Node identity must not automatically expose the operator's personal PrivCord identity.

Infrastructure credentials and user messaging credentials must remain logically separated.

## 22. Network Trust Model

A decentralized network must not assume that all participating nodes are trustworthy.

The architecture must distinguish:

- Authenticated nodes.
- User-trusted nodes.
- Independently operated nodes.
- Unknown nodes.
- Restricted nodes.
- Blocked nodes.

Authentication proves control of an identity; it does not prove that the operator is trustworthy.

PrivCord must not rely on a simplistic reputation score as its only security mechanism.

Investigate protections against:

- Sybil attacks.
- Eclipse attacks.
- Malicious peer advertisements.
- Discovery poisoning.
- Relay impersonation.
- Routing manipulation.
- Node collusion.
- Resource exhaustion.

Document which threats are mitigated and which remain possible.

## 23. Metadata Privacy

End-to-end encryption protects message contents but does not automatically protect communication metadata.

Infrastructure operators may potentially observe:

- Connection timestamps.
- IP addresses.
- Traffic volumes.
- Message sizes.
- Connection frequency.
- Network participation.
- Routing relationships.

PrivCord must minimize unnecessary metadata exposure.

Investigate:

- Short-lived discovery records.
- Ephemeral identifiers where compatible.
- Metadata-minimized routing.
- Separation of infrastructure and messaging identities.
- Encrypted discovery mechanisms where practical.
- Configurable relay usage.
- Limited log retention.
- Optional traffic padding where justified.

Do not claim complete anonymity without a verified threat model and supporting evidence.

## 24. Abuse Prevention

Public infrastructure must not become an unrestricted forwarding or storage service.

Implement:

- Connection rate limits.
- Message size limits.
- Storage quotas.
- Bandwidth limits.
- Request validation.
- Connection timeouts.
- Queue limits.
- Replay protection.
- Configurable access policies.
- Temporary resource restrictions.
- Operator-controlled node shutdown.

Abuse prevention must not require unnecessary access to private message contents.

Do not create centralized surveillance mechanisms merely to simplify moderation.

## 25. Push Notification Independence

Audit current notification dependencies.

Determine which features depend on:

- Firebase Cloud Messaging.
- Apple Push Notification Service.
- Persistent background connections.
- Local notifications.
- Platform-specific services.

Where supported, investigate alternatives such as:

- UnifiedPush.
- Self-hosted notification distributors.
- Persistent authenticated connections.
- Local notification generation.

Platform-imposed dependencies must be clearly documented.

Do not promise reliable background notifications without platform support.

Push notification payloads must not unnecessarily expose private message contents.

## 26. Infrastructure Administration

Provide appropriate administration tools for node operators.

Operators should be able to view:

- Node status.
- Software version.
- Supported capabilities.
- Active connection counts.
- Resource consumption.
- Bandwidth usage.
- Storage utilization.
- Error rates.
- Node uptime.
- Configuration status.

Operators must not be able to access:

- Private message plaintext.
- User private keys.
- Private contact lists.
- Unnecessary personal information.

Administrative interfaces must use secure authentication and restrictive defaults.

Do not expose administration interfaces publicly without appropriate protection.

## 27. User Interface Requirements

Ordinary users should not need to understand distributed networking.

The default experience must remain similar to conventional messaging applications.

Advanced network settings may display:

- Network status.
- Active connection type.
- Direct or relayed communication.
- Authorized infrastructure.
- Available nodes.
- Private network configuration.
- Resource participation settings.
- Connection diagnostics.

Users should be able to:

- Add a custom node.
- Remove a custom node.
- Restrict communication to trusted infrastructure.
- Disable community participation.
- Configure resource limits.
- Review privacy implications.
- Export sanitized diagnostics.

Do not overwhelm the main conversation interface with infrastructure information.

## 28. Protocol Versioning and Updates

Independent node operators may run different software versions.

Implement:

- Explicit protocol version identifiers.
- Capability negotiation.
- Backward compatibility where practical.
- Safe rejection of unsupported versions.
- Documented compatibility policies.
- Signed software releases.
- Dependency security monitoring.
- Upgrade and rollback procedures.

A single outdated node must not destabilize the wider network.

Automatic software updates must not execute unverified code.

## 29. Infrastructure Observability

Introduce privacy-preserving operational monitoring.

Measure:

- Connection success rates.
- Relay availability.
- Discovery success rates.
- Message forwarding latency.
- Mailbox storage utilization.
- Connection recovery time.
- Resource consumption.
- Node uptime.
- Network failure rates.

Prefer local metrics and aggregated statistics.

Any external telemetry must be disclosed and appropriately controlled.

Do not introduce mandatory invasive analytics.

## 30. Performance and Scalability

The infrastructure must support increasing network participation without requiring uncontrolled resource growth.

Implement:

- Bounded routing tables.
- Efficient connection management.
- Adaptive discovery.
- Connection reuse.
- Bounded message queues.
- Configurable resource allocation.
- Efficient serialization.
- Controlled retries.
- Storage expiration.
- Backpressure mechanisms.

Benchmark resource consumption at multiple network sizes.

Initial proposed test environments:

| Environment | Purpose |
|---|---|
| 2 nodes | Basic connectivity |
| 5 nodes | Discovery and failover |
| 10 nodes | Small distributed network |
| 50 simulated nodes | Moderate network behavior |
| 100 simulated nodes | Resource and routing analysis |
| 1,000 simulated nodes | Scalability investigation |
| 10,000 simulated nodes | Optional advanced load testing |

Simulation results must not be presented as proof of equivalent real-world production capacity.

## 31. Testing Requirements

### 31.1 Unit Testing

Test:

- Node identity management.
- Discovery records.
- Node selection.
- Connection authentication.
- Relay eligibility.
- Mailbox expiration.
- Resource limits.
- Protocol version negotiation.
- Failover logic.
- Message deduplication.

### 31.2 Integration Testing

Test interactions between:

- Clients and bootstrap nodes.
- Clients and discovery nodes.
- Clients and relay nodes.
- Clients and mailbox nodes.
- Multiple independently operated nodes.
- Native PrivCord transports.
- External protocol adapters.
- Private network configurations.

### 31.3 Infrastructure Failure Testing

Conduct controlled failure simulations:

- Bootstrap node shutdown.
- Relay node shutdown.
- Mailbox node shutdown.
- Multiple simultaneous node failures.
- Network partitions.
- Temporary DNS failures.
- Internet connectivity loss.
- Database corruption recovery.
- Disk exhaustion.
- Process crashes.
- Infrastructure restart.
- Certificate or credential expiration.

### 31.4 Physical Device Testing

Use actual devices wherever available.

Test:

- Multiple Android phones.
- Desktop clients where supported.
- Home Wi-Fi networks.
- Mobile data networks.
- Carrier-grade NAT.
- Different internet providers.
- Private local networks.
- Self-hosted nodes.
- Background application operation.
- Device restart.
- Extended offline operation.

### 31.5 Security Testing

Conduct controlled tests for:

- Node impersonation.
- Invalid authentication.
- Discovery poisoning.
- Malformed advertisements.
- Replay attacks.
- Sybil resistance.
- Eclipse resistance.
- Relay abuse.
- Mailbox abuse.
- Resource exhaustion.
- Unauthorized administration access.
- Cross-network data leakage.
- Sensitive logging.
- Dependency vulnerabilities.

Do not conduct disruptive testing against public infrastructure without authorization.

### 31.6 Long-Duration Testing

Run controlled reliability tests lasting:

- One hour.
- Six hours.
- Twenty-four hours.
- Seventy-two hours.
- Seven days where resources permit.

Monitor:

- Memory leaks.
- Connection stability.
- Storage growth.
- Resource consumption.
- Recovery behavior.
- Queue accumulation.
- Routing table growth.
- Message delivery failures.

Report actual completed test durations.

## 32. Proposed Acceptance Metrics

| Metric | Target |
|---|---|
| Native functionality regression tests | 100% pass |
| Critical security vulnerabilities | Zero unresolved |
| High-severity security vulnerabilities | Zero unresolved before production release |
| Private message plaintext exposed to relays | Zero |
| Unauthorized private key exposure | Zero |
| Duplicate displayed messages | Zero in defined tests |
| Eligible controlled message delivery | At least 99% |
| Single-node failure recovery | Successful when eligible alternatives exist |
| Unbounded resource growth | Zero observed in defined stress tests |
| Unauthorized private network access | Zero in defined security tests |
| Self-hosted deployment | Successfully demonstrated |
| Central infrastructure outage | Alternative supported communication demonstrated |
| Node shutdown recovery | Successfully demonstrated |

All measurements must include documented conditions, test durations, infrastructure configurations, and limitations.

## 33. Implementation Roadmap

### Phase 0 – Infrastructure Audit

- Inspect the current repository.
- Identify centralized dependencies.
- Review previous PRD implementation status.
- Establish network performance baselines.
- Document existing security boundaries.
- Evaluate candidate technologies.

### Phase 1 – Distributed Node Foundation

- Implement node identity.
- Define node roles.
- Implement node lifecycle management.
- Introduce secure node configuration.
- Implement authenticated capability negotiation.

### Phase 2 – Distributed Discovery

- Implement multiple bootstrap sources.
- Introduce compatible peer discovery.
- Implement authenticated discovery records.
- Add discovery recovery.
- Validate private network isolation.

### Phase 3 – Relay Infrastructure

- Implement compatible relay services.
- Add secure forwarding.
- Implement resource limits.
- Introduce relay selection.
- Validate infrastructure failover.

### Phase 4 – Encrypted Mailbox Infrastructure

- Implement authorized encrypted storage.
- Add message expiration.
- Implement retrieval authentication.
- Introduce delivery reconciliation.
- Validate optional redundancy.

### Phase 5 – Self-Hosting

- Package node software.
- Create supported deployment configurations.
- Provide administration tools.
- Document installation and maintenance.
- Validate independent infrastructure operation.

### Phase 6 – Private Networks

- Implement isolated network configurations.
- Add membership controls.
- Support private bootstrap nodes.
- Validate network separation.
- Introduce private infrastructure preferences.

### Phase 7 – Production Hardening

- Conduct extensive security testing.
- Run long-duration reliability tests.
- Perform scalability benchmarks.
- Optimize resource consumption.
- Resolve regressions.
- Complete documentation.
- Prepare staged release.

## 34. Infrastructure Cost Requirements

PrivCord must remain financially sustainable.

The development agent must evaluate:

- Server bandwidth costs.
- Relay bandwidth consumption.
- Mailbox storage costs.
- Push notification dependencies.
- Infrastructure monitoring costs.
- Domain and certificate requirements.
- Hardware requirements.
- Community hosting requirements.
- Maintenance overhead.

Prefer open-source and self-hostable components.

Avoid unnecessary paid APIs.

Do not assume that decentralized infrastructure has zero operating costs.

Community-operated nodes must remain voluntary.

## 35. Explicitly Excluded Features

The initial implementation shall not introduce:

- Cryptocurrency requirements.
- Blockchain-based message storage.
- Mandatory tokens.
- Mining mechanisms.
- Financial incentives for node operators.
- Unrestricted anonymous proxy services.
- Unlimited public storage.
- Automatic private message bridging.
- Mandatory public relay participation.
- Custom unreviewed cryptographic algorithms.
- Automatic installation of unverified node software.
- Claims of guaranteed anonymity.
- Claims of guaranteed communication without any available network path.

These exclusions prevent unnecessary complexity, abuse risks, and infrastructure costs.

## 36. Risk Assessment

| Risk | Severity | Mitigation |
|---|---|---|
| Malicious infrastructure operators | Critical | End-to-end encryption and authenticated connections |
| Sybil attacks | High | Discovery diversity and appropriate admission controls |
| Eclipse attacks | High | Multiple independent discovery sources |
| Metadata exposure | High | Data minimization and transparent privacy controls |
| Relay abuse | High | Resource limits and access policies |
| Mailbox abuse | High | Quotas and expiration |
| NAT traversal failures | High | Compatible relay fallback |
| Infrastructure fragmentation | High | Versioning and compatibility negotiation |
| Community node unreliability | High | Health monitoring and failover |
| Battery consumption | High | Optional resource contribution |
| Hosting costs | Medium–High | Efficient routing and bounded storage |
| Centralized bootstrap dependence | High | Multiple configurable bootstrap sources |
| Supply chain compromise | Critical | Signed releases and dependency verification |
| Native feature regressions | Critical | Automated regression testing |
| Maintenance complexity | High | Modular architecture and documentation |

## 37. Development Agent Instructions

The development agent must:

1. Inspect the latest PrivCord repository before implementing changes.
2. Review PRD 001 and PRD 002.
3. Determine which requirements already exist.
4. Reuse working infrastructure.
5. Avoid unnecessary architectural rewrites.
6. Evaluate established networking libraries before building custom implementations.
7. Document the selected architecture.
8. Maintain compatibility with existing clients where practical.
9. Preserve existing encryption guarantees.
10. Avoid custom cryptographic algorithms.
11. Never hardcode private keys or credentials.
12. Implement secure defaults.
13. Add tests for every major component.
14. Conduct physical-device testing wherever possible.
15. Run controlled infrastructure failure tests.
16. Measure actual resource consumption.
17. Fix regressions before merging affected changes.
18. Use small, reviewable pull requests.
19. Provide rollback procedures.
20. Document unresolved limitations.
21. Never fabricate test results.
22. Never claim decentralization beyond demonstrated capabilities.
23. Never introduce unnecessary paid dependencies.
24. Never expose private message contents to infrastructure operators.
25. Never merge unresolved release-blocking security failures.

## 38. Required Deliverables

The development agent must produce:

- Existing infrastructure audit.
- Centralized dependency map.
- Distributed network architecture.
- Technology selection assessment.
- Network threat model.
- Node identity implementation.
- Distributed discovery implementation.
- Bootstrap infrastructure.
- Relay infrastructure.
- Encrypted mailbox infrastructure.
- Node selection and failover mechanisms.
- Self-hosting packages.
- Private network implementation.
- Node administration tools.
- Automated test suite.
- Physical-device test reports.
- Infrastructure failure test reports.
- Security assessment.
- Scalability benchmarks.
- Resource consumption benchmarks.
- Infrastructure cost assessment.
- Operator documentation.
- User documentation.
- Known limitations.
- Release readiness report.

## 39. Definition of Done

The initial distributed infrastructure release is complete only when:

- Multiple independently operated nodes can participate.
- Clients can discover eligible infrastructure.
- Direct communication remains functional.
- Supported relayed communication works.
- Encrypted mailbox delivery works where implemented.
- Infrastructure operators cannot decrypt private message payloads.
- Individual node failures do not disable communication when alternatives exist.
- Self-hosting has been successfully demonstrated.
- Private networks remain isolated.
- Resource limits are enforced.
- Native PrivCord functionality remains operational.
- Security and regression testing is completed.
- Known limitations are documented.
- Deployment and rollback procedures are available.

## 40. Final Implementation Directive

Begin with Phase 0.

Audit PrivCord's existing infrastructure and determine which centralized dependencies can realistically be reduced or replaced.

Build a modular distributed communication network that prioritizes direct connections, independently operated infrastructure, secure relays, and encrypted delayed delivery.

PrivCord must remain usable without requiring ordinary users to understand decentralized networking.

Do not confuse decentralization with anonymity, guaranteed availability, unlimited scalability, or zero operating costs.

Prioritize measurable resilience, security, reliability, maintainability, and user autonomy over unnecessary architectural complexity.