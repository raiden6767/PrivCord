package com.duochat.app.ble

import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import android.os.SystemClock
import java.security.SecureRandom
import java.util.UUID
import uniffi.privcord_ffi.BleScanDto

/**
 * Bluetooth LE mesh radio. UNTESTED ON HARDWARE: compiled against the Android API and exercised only through
 * the [MeshRadio] fake in unit tests. Treat it as a first draft until it has run between real phones.
 *
 * Every phone does both GATT jobs at once. It advertises the mesh service (so others can find it) and hosts the
 * service (others write packets to RX and receive them as TX notifications); it also scans and connects out to
 * other phones. To avoid two phones connecting to each other twice, each advertises a random 4-byte node id and
 * only the phone with the smaller id connects out. At most [MAX_LINKS] links are kept.
 *
 * Unlike the contact-to-contact link (BleTransport), this one is open to strangers and not encrypted at the link
 * layer: the mesh only carries messages that are already end-to-end encrypted or signed (the Rust engine decides what to relay).
 */
@SuppressLint("MissingPermission")
class AndroidMeshRadio private constructor(
    private val context: Context,
    private val bitChat: BitChatListener?,
    private val allowed: () -> Boolean,
) : MeshRadio {
    constructor(context: Context) : this(context, null, { true })

    internal interface BitChatListener {
        fun onLinkUp(link: String)
        fun onLinkDown(link: String)
        fun onChunk(link: String, bytes: ByteArray): Boolean
    }

    companion object {
        internal fun bitChat(context: Context, listener: BitChatListener, allowed: () -> Boolean) =
            AndroidMeshRadio(context, listener, allowed)

        private val BITCHAT_SERVICE = UUID.fromString("f47b5e2d-4a9e-4c5a-9b3f-8e1d2c3a4b5c")
        private val BITCHAT_PACKET = UUID.fromString("a1b2c3d4-e5f6-4a5b-8c9d-0e1f2a3b4c5d")
        private val SERVICE: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ef0")
        private val RX: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ef1")
        private val TX: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ef2")
        private val CCCD: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
        private const val COMPANY_ID = 0xFFFF
        private const val MAX_LINKS = 5
        private const val REQUESTED_MTU = 247
        private const val WRITE_TIMEOUT_MS = 3_000L
        private const val RETRY_CHUNK_MS = 80L
        /** Most bytes queued for one link before [send] refuses more. */
        private const val MAX_QUEUED_BYTES = 512 * 1024
        private const val SCAN_WINDOW_MS = 12_000L
        private const val SCAN_REST_MS = 48_000L
        private const val BITCHAT_RECONNECT_MS = 3_000L
        private const val MAX_RECONNECT_HISTORY = 64
        private const val MAX_EARLY_CHUNKS = 16
    }

    private class Link(val id: String, val device: BluetoothDevice, val viaServer: Boolean) {
        var gatt: BluetoothGatt? = null
        var rx: BluetoothGattCharacteristic? = null
        @Volatile var mtu = BleConstants.DEFAULT_MTU
        @Volatile var ready = false
        val reassembler = BleReassembler()
        val outbound = ArrayDeque<ByteArray>()
        /** Bytes waiting in [outbound]; read by [send] off the radio thread, so atomic. */
        val queuedBytes = BleQueueBudget(MAX_QUEUED_BYTES)
        var busy = false
        /** Bumped on every chunk sent, so a late "radio is slow" timer for an earlier chunk cannot release a later one. */
        var turn = 0
        var discovering = false
        var refusals = 0
        var subscribing = false
        val earlyNotifications = ArrayDeque<ByteArray>()
    }

    private val serviceUuid = if (bitChat == null) SERVICE else BITCHAT_SERVICE
    private val rxUuid = if (bitChat == null) RX else BITCHAT_PACKET
    private val txUuid = if (bitChat == null) TX else BITCHAT_PACKET
    private val rawCallbacks = java.util.concurrent.atomic.AtomicInteger()
    private val rawOverflow = java.util.concurrent.atomic.AtomicBoolean()
    private val rawScanQueued = java.util.concurrent.atomic.AtomicBoolean()
    @Volatile private var serverGeneration = 0L
    private val handler = SafeRadioHandler { stop() }
    private val manager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
    private val nodeId = ByteArray(4).also { SecureRandom().nextBytes(it) }
    private val links = java.util.concurrent.ConcurrentHashMap<String, Link>()
    /** Outgoing connections still being set up, kept so stopping the mesh can close them too. */
    private val connecting = HashMap<String, Link>()
    private val reconnectAfter = LinkedHashMap<String, Long>()
    /** Packet size each connected central agreed; it is agreed before the central subscribes and its link exists. */
    private val serverMtu = HashMap<String, Int>()
    private var listener: MeshRadio.Listener? = null
    private var server: BluetoothGattServer? = null
    private var txChar: BluetoothGattCharacteristic? = null
    private var advertiseCallback: AdvertiseCallback? = null
    private var scanCallback: ScanCallback? = null
    private var started = false
    private var adapterWatch: android.content.BroadcastReceiver? = null
    private var scanWaitTurn = 0
    private var scanPolicy: BleScanDto? = null

    override val linkCount: Int get() = links.values.count { it.ready }

    @Volatile private var wanted = false

    private fun permitted() = wanted && !rawOverflow.get() && allowed()

    internal fun bitChatRunning() = bitChat != null && permitted()

    /** The shared background policy changed how hard to scan (screen on/off, battery, power saver). */
    private val policyChanged: () -> Unit = {
        handler.post {
            if (started) {
                val plan = com.duochat.app.engine.BackgroundPolicy.plan.bleScan
                if (plan != scanPolicy) {
                    stopScan()
                    startScan()
                }
            }
        }
    }

    override fun start(listener: MeshRadio.Listener) {
        handler.post { startRadio(listener) }
    }

    internal suspend fun startBitChat() = kotlinx.coroutines.suspendCancellableCoroutine<Unit> { started ->
        checkNotNull(bitChat)
        if (!handler.post {
            if (started.isActive) started.resumeWith(runCatching { startRadio(null) })
        }) {
            started.resumeWith(Result.failure(IllegalStateException("The Bluetooth radio is unavailable.")))
        }
    }

    private fun startRadio(listener: MeshRadio.Listener?) {
        if (wanted && this.listener === listener) {
            tryStart()
            return
        }
        if (wanted) teardown()
        else com.duochat.app.engine.BackgroundPolicy.addListener(policyChanged)
        wanted = true
        this.listener = listener
        watchAdapter()
        tryStart()
    }

    /**
     * Bluetooth switched off: the mesh lets go of everything (instead of sitting on dead links). Switched back on: it
     * starts again by itself.
     */
    private fun watchAdapter() {
        if (adapterWatch != null) return
        val receiver = object : android.content.BroadcastReceiver() {
            override fun onReceive(c: Context, intent: android.content.Intent) {
                when (intent.getIntExtra(android.bluetooth.BluetoothAdapter.EXTRA_STATE, android.bluetooth.BluetoothAdapter.ERROR)) {
                    android.bluetooth.BluetoothAdapter.STATE_TURNING_OFF, android.bluetooth.BluetoothAdapter.STATE_OFF -> handler.post { if (runCatching { manager?.adapter?.isEnabled }.getOrDefault(false) != true) teardown() }
                    android.bluetooth.BluetoothAdapter.STATE_ON -> handler.post { tryStart() }
                }
            }
        }
        androidx.core.content.ContextCompat.registerReceiver(
            context, receiver, android.content.IntentFilter(android.bluetooth.BluetoothAdapter.ACTION_STATE_CHANGED),
            androidx.core.content.ContextCompat.RECEIVER_EXPORTED,
        )
        adapterWatch = receiver
    }

    /** Lets go of the radio but stays wanted, so [tryStart] can bring it back. */
    private fun teardown() {
        started = false
        serverGeneration++
        runCatching { manager?.adapter?.bluetoothLeAdvertiser?.stopAdvertising(advertiseCallback) }
        stopScan()
        for (l in links.values.toList() + connecting.values.toList()) drop(l)
        runCatching { server?.close() }
        server = null
        txChar = null
        advertiseCallback = null
        links.clear()
        connecting.clear()
        reconnectAfter.clear()
        serverMtu.clear()
    }

    /** Bluetooth state broadcasts and the permission flow retry startup when the radio becomes usable. */
    fun refresh() { handler.post { tryStart() } }

    private fun tryStart() {
        if (started || !permitted() || !BlePermissions.granted(context)) return
        val adapter = manager?.adapter
        if (adapter == null || !adapter.isEnabled) return
        started = true
        // The mesh starts on its own at launch when it is on, so a radio call that throws must stop the mesh, not crash
        // the app (which would then crash again on every launch).
        try {
            startServer()
            // Wait for the server to confirm the service before advertising it.
            startScan()
        } catch (t: Throwable) {
            android.util.Log.w("DuoChat", "Bluetooth mesh could not start", t)
            teardown()
        }
    }

    override fun stop() {
        handler.post {
            wanted = false
            com.duochat.app.engine.BackgroundPolicy.removeListener(policyChanged)
            adapterWatch?.let { runCatching { context.unregisterReceiver(it) } }
            adapterWatch = null
            teardown()
            // Callbacks already queued (a connection finishing setup, a packet) must not reach the engine once the mesh is off.
            listener = null
        }
    }

    internal fun sendBitChat(link: String, packet: ByteArray): Boolean {
        if (bitChat == null || !permitted()) return false
        val l = links[link]?.takeIf { it.ready } ?: return false
        val chunks = uniffi.privcord_ffi.bitchatGattFrames(packet, BleConstants.chunkBytes(l.mtu).toUShort())
        return chunks.isNotEmpty() && enqueue(l, chunks)
    }

    override fun send(link: String, json: String): Boolean {
        if (bitChat != null) return false
        val l = links[link]
        if (l == null || !l.ready) return false
        val chunks = try {
            BleFraming.chunkJson(json, BleConstants.chunkBytes(l.mtu))
        } catch (_: BleFramingException) {
            return false
        }
        return enqueue(l, chunks)
    }

    private fun enqueue(l: Link, chunks: List<ByteArray>): Boolean {
        // A slow neighbour must not let the queue grow without end: past the cap the whole packet is refused (never
        // part of it) and the engine treats the link as down and hands the packet on later.
        val bytes = chunks.sumOf { it.size }
        if (!l.queuedBytes.reserve(bytes)) return false
        if (!handler.post {
            if (!l.ready || links[l.id] !== l || !permitted()) {
                l.queuedBytes.release(bytes)
                return@post
            }
            l.outbound.addAll(chunks)
            pump(l)
        }) {
            l.queuedBytes.release(bytes)
            return false
        }
        return true
    }

    /* ---------------- hosting ---------------- */

    private fun startServer() {
        val srv = manager?.openGattServer(context, serverCallback(++serverGeneration)) ?: return
        val service = BluetoothGattService(serviceUuid, BluetoothGattService.SERVICE_TYPE_PRIMARY)
        val write = BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE or BluetoothGattCharacteristic.PROPERTY_WRITE
        val tx = if (bitChat == null) {
            service.addCharacteristic(BluetoothGattCharacteristic(rxUuid, write, BluetoothGattCharacteristic.PERMISSION_WRITE))
            BluetoothGattCharacteristic(txUuid, BluetoothGattCharacteristic.PROPERTY_NOTIFY, BluetoothGattCharacteristic.PERMISSION_READ)
        } else {
            BluetoothGattCharacteristic(txUuid, BluetoothGattCharacteristic.PROPERTY_NOTIFY or write, BluetoothGattCharacteristic.PERMISSION_WRITE)
        }
        tx.addDescriptor(BluetoothGattDescriptor(CCCD, BluetoothGattDescriptor.PERMISSION_READ or BluetoothGattDescriptor.PERMISSION_WRITE))
        service.addCharacteristic(tx)
        txChar = tx
        server = srv
        if (!srv.addService(service)) {
            runCatching { srv.close() }
            server = null
            txChar = null
            val failed = ++serverGeneration
            handler.postDelayed({ if (started && permitted() && server == null && serverGeneration == failed) startServer() }, SCAN_REST_MS)
            BleLog.add("mesh service registration refused")
        }
    }

    private fun serverCallback(generation: Long) = object : BluetoothGattServerCallback() {
        private fun current() = serverGeneration == generation && permitted()

        override fun onServiceAdded(status: Int, service: BluetoothGattService) {
            handler.post {
                if (!started || !current() || server == null || service.uuid != serviceUuid) return@post
                if (status == BluetoothGatt.GATT_SUCCESS) startAdvertising()
                else {
                    runCatching { server?.close() }
                    server = null
                    txChar = null
                    val failed = ++serverGeneration
                    handler.postDelayed({ if (started && permitted() && server == null && serverGeneration == failed) startServer() }, SCAN_REST_MS)
                    BleLog.add("mesh service registration failed ($status)")
                }
            }
        }

        override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) {
            handler.post {
                if (!started || !current()) return@post
                if (newState == android.bluetooth.BluetoothProfile.STATE_DISCONNECTED) {
                    serverMtu.remove(device.address)
                    links["s:${device.address}"]?.let {
                        if (bitChat != null) BleLog.add("BitChat incoming GATT disconnected (status $status)")
                        drop(it, disconnectServer = false)
                    }
                }
            }
        }

        override fun onMtuChanged(device: BluetoothDevice, mtu: Int) {
            handler.post {
                if (!started || !current()) return@post
                if (bitChat == null || serverMtu.size < MAX_LINKS || serverMtu.containsKey(device.address)) serverMtu[device.address] = mtu
                links["s:${device.address}"]?.mtu = mtu
            }
        }

        override fun onDescriptorWriteRequest(
            device: BluetoothDevice, requestId: Int, descriptor: BluetoothGattDescriptor, preparedWrite: Boolean,
            responseNeeded: Boolean, offset: Int, value: ByteArray,
        ) {
            val enable = value.contentEquals(BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE)
            val disable = value.contentEquals(BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE)
            handler.post {
                if (!started || !current()) return@post
                val id = "s:${device.address}"
                val status = when {
                    descriptor.uuid != CCCD || preparedWrite || offset != 0 || (!enable && !disable) -> BluetoothGatt.GATT_FAILURE
                    enable && links.size + connecting.size >= MAX_LINKS && !links.containsKey(id) -> BluetoothGatt.GATT_FAILURE
                    else -> BluetoothGatt.GATT_SUCCESS
                }
                if (responseNeeded) runCatching { server?.sendResponse(device, requestId, status, 0, null) }
                if (status != BluetoothGatt.GATT_SUCCESS) return@post
                if (disable) {
                    links[id]?.let { drop(it, disconnectServer = bitChat == null) }
                    return@post
                }
                val l = links.getOrPut(id) {
                    Link(id, device, viaServer = true).also { it.mtu = serverMtu[device.address] ?: BleConstants.DEFAULT_MTU }
                }
                if (!l.ready) {
                    l.ready = true
                    linkUp(id)
                }
            }
        }

        override fun onCharacteristicWriteRequest(
            device: BluetoothDevice, requestId: Int, characteristic: BluetoothGattCharacteristic, preparedWrite: Boolean,
            responseNeeded: Boolean, offset: Int, value: ByteArray,
        ) {
            if (!current()) return
            val link = links["s:${device.address}"]
            val accepted = !preparedWrite && offset == 0 && characteristic.uuid == rxUuid && link?.ready == true && queueIncoming(value) {
                if (current() && links[link.id] === link) link else null
            }
            val status = if (accepted) BluetoothGatt.GATT_SUCCESS else BluetoothGatt.GATT_FAILURE
            if (responseNeeded) runCatching { server?.sendResponse(device, requestId, status, 0, null) }
        }

        override fun onNotificationSent(device: BluetoothDevice, status: Int) {
            handler.post {
                if (!started || !current()) return@post
                links["s:${device.address}"]?.let { if (status != BluetoothGatt.GATT_SUCCESS) drop(it) else { it.busy = false; pump(it) } }
            }
        }
    }

    private fun startAdvertising() {
        if (!started || !permitted() || server == null || advertiseCallback != null) return
        val advertiser = manager?.adapter?.bluetoothLeAdvertiser ?: return
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_POWER)
            .setConnectable(true)
            .setTimeout(0)
            .build()
        val data = AdvertiseData.Builder().setIncludeDeviceName(false).addServiceUuid(ParcelUuid(serviceUuid)).build()
        val scanResponse = AdvertiseData.Builder().setIncludeDeviceName(false).apply {
            if (bitChat == null) addManufacturerData(COMPANY_ID, nodeId)
        }.build()
        val callback = object : AdvertiseCallback() {
            override fun onStartSuccess(settingsInEffect: AdvertiseSettings?) {
                BleLog.add("mesh advertising: started")
            }

            override fun onStartFailure(errorCode: Int) {
                BleLog.add("mesh advertising failed (${BleLog.advertiseFailure(errorCode)})")
                handler.post {
                    if (advertiseCallback !== this) return@post
                    advertiseCallback = null
                    val generation = serverGeneration
                    handler.postDelayed({ if (started && serverGeneration == generation) startAdvertising() }, SCAN_REST_MS)
                }
            }
        }
        advertiseCallback = callback
        advertiser.startAdvertising(settings, data, scanResponse, callback)
    }

    /* ---------------- reaching out ---------------- */

    private fun startScan() {
        if (!started || !permitted() || scanCallback != null) return
        val scanner = manager?.adapter?.bluetoothLeScanner ?: return
        // How hard to scan is the shared background policy's call; "off" means only advertising and the server stay up,
        // so neighbours that scan can still find this phone.
        val policy = com.duochat.app.engine.BackgroundPolicy.plan.bleScan
        scanPolicy = policy
        val mode = when (policy) {
            BleScanDto.OFF -> return
            BleScanDto.LOW_POWER -> ScanSettings.SCAN_MODE_LOW_POWER
            BleScanDto.BALANCED -> ScanSettings.SCAN_MODE_BALANCED
        }
        val wait = ScanLimiter.shared.reserve(android.os.SystemClock.elapsedRealtime())
        if (wait > 0) {
            val turn = ++scanWaitTurn
            handler.postDelayed({ if (started && scanWaitTurn == turn) startScan() }, wait)
            return
        }
        val filter = ScanFilter.Builder().setServiceUuid(ParcelUuid(serviceUuid)).build()
        val settings = ScanSettings.Builder().setScanMode(mode).build()
        BleLog.add("mesh scanning: started")
        val callback = object : ScanCallback() {
            override fun onScanFailed(errorCode: Int) {
                BleLog.add("mesh scan failed (${BleLog.scanFailure(errorCode)})")
                handler.post {
                    if (scanCallback !== this) return@post
                    stopScan()
                    val turn = scanWaitTurn
                    handler.postDelayed({ if (started && scanWaitTurn == turn) startScan() }, SCAN_REST_MS)
                }
            }

            override fun onScanResult(callbackType: Int, result: ScanResult) {
                if (bitChat == null) {
                    val theirId = result.scanRecord?.getManufacturerSpecificData(COMPANY_ID) ?: return
                    // Only the phone with the smaller node id connects out on the native mesh.
                    if (theirId.size != nodeId.size || compare(nodeId, theirId) >= 0) return
                }
                if (bitChat != null && !rawScanQueued.compareAndSet(false, true)) return
                handler.post {
                    try {
                        if (scanCallback === this) connectTo(result.device)
                    } finally {
                        if (bitChat != null) rawScanQueued.set(false)
                    }
                }
            }
        }
        scanCallback = callback
        scanner.startScan(listOf(filter), settings, callback)
        if (policy == BleScanDto.LOW_POWER) {
            handler.postDelayed({
                if (scanCallback === callback) {
                    stopScan()
                    val turn = scanWaitTurn
                    handler.postDelayed({ if (started && scanWaitTurn == turn) startScan() }, SCAN_REST_MS)
                }
            }, SCAN_WINDOW_MS)
        }
    }

    private fun stopScan() {
        scanWaitTurn++
        val callback = scanCallback ?: return
        scanCallback = null
        runCatching { manager?.adapter?.bluetoothLeScanner?.stopScan(callback) }
    }

    private fun compare(a: ByteArray, b: ByteArray): Int {
        for (i in 0 until minOf(a.size, b.size)) {
            val d = (a[i].toInt() and 0xff) - (b[i].toInt() and 0xff)
            if (d != 0) return d
        }
        return a.size - b.size
    }

    private fun connectTo(device: BluetoothDevice) {
        val id = "c:${device.address}"
        if (!started || !permitted() || links.containsKey(id) || connecting.containsKey(id) || links.size + connecting.size >= MAX_LINKS) return
        if (bitChat != null && (links["s:${device.address}"]?.ready == true ||
                (reconnectAfter[id] ?: 0L) > SystemClock.elapsedRealtime())) return
        val l = Link(id, device, viaServer = false)
        connecting[id] = l
        try {
            l.gatt = device.connectLe(context, clientCallback(l))
            if (l.gatt == null) { connecting.remove(id, l); return }
        } catch (t: Throwable) {
            android.util.Log.w("DuoChat", "Bluetooth mesh connect failed", t)
            drop(l)
            return
        }
        // An attempt that never calls back (or stalls in setup) would hold one of the few link slots for good.
        handler.postDelayed({ if (!l.ready && connecting[id] === l) drop(l) }, BleTimeouts.SETUP_MS)
    }

    private fun discover(l: Link, gatt: BluetoothGatt) {
        if (l.discovering || l.gatt !== gatt || !permitted()) return
        l.discovering = true
        if (!gatt.discoverServices()) {
            drop(l)
        }
    }

    private fun clientCallback(l: Link) = object : BluetoothGattCallback() {
        override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
            handler.post {
                if (l.gatt !== gatt) return@post
                if (!permitted()) {
                    drop(l)
                    return@post
                }
                if (status == BluetoothGatt.GATT_SUCCESS && newState == android.bluetooth.BluetoothProfile.STATE_CONNECTED) {
                    // Refused, or never answered on some phones: carry on with the default packet size.
                    if (!gatt.requestMtu(if (bitChat == null) REQUESTED_MTU else BleConstants.REQUESTED_MTU)) discover(l, gatt)
                    else handler.postDelayed({ discover(l, gatt) }, BleTimeouts.MTU_MS)
                } else {
                    if (bitChat != null) BleLog.add("BitChat outgoing GATT disconnected (status $status)")
                    drop(l)
                }
            }
        }

        override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
            handler.post {
                if (l.gatt !== gatt) return@post
                if (status == BluetoothGatt.GATT_SUCCESS) l.mtu = mtu
                discover(l, gatt)
            }
        }

        override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
            handler.post {
                if (l.gatt !== gatt || connecting[l.id] !== l || !permitted()) return@post
                if (status != BluetoothGatt.GATT_SUCCESS) { drop(l); return@post }
                val service = gatt.getService(serviceUuid)
                val tx = service?.getCharacteristic(txUuid)
                l.rx = service?.getCharacteristic(rxUuid)
                val cccd = tx?.getDescriptor(CCCD)
                if (tx == null || l.rx == null || cccd == null) {
                    drop(l)
                    return@post
                }
                if (!gatt.setCharacteristicNotification(tx, true)) { drop(l); return@post }
                l.subscribing = true
                val written = if (Build.VERSION.SDK_INT >= 33) gatt.writeDescriptor(cccd, BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE) == BluetoothGatt.GATT_SUCCESS
                else {
                    @Suppress("DEPRECATION")
                    cccd.value = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
                    @Suppress("DEPRECATION")
                    gatt.writeDescriptor(cccd)
                }
                if (!written) drop(l)
            }
        }

        override fun onDescriptorWrite(gatt: BluetoothGatt, descriptor: BluetoothGattDescriptor, status: Int) {
            handler.post {
                if (l.ready || l.gatt !== gatt || descriptor.uuid != CCCD) return@post
                // A connection the mesh let go of meanwhile (stopped, Bluetooth off, timed out) is closed, never revived.
                if (status == BluetoothGatt.GATT_SUCCESS && started && permitted() && l.gatt === gatt && connecting.remove(l.id, l)) {
                    links[l.id] = l
                    l.ready = true
                    l.subscribing = false
                    linkUp(l.id)
                    while (l.ready) {
                        val early = l.earlyNotifications.removeFirstOrNull() ?: break
                        received(l, early)
                    }
                } else {
                    drop(l)
                }
            }
        }

        override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, value: ByteArray) {
            if (characteristic.uuid == txUuid) queueIncoming(value) { l.takeIf { it.gatt === gatt } }
        }

        @Deprecated("Kept for API 31 and older")
        override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic) {
            @Suppress("DEPRECATION")
            val value = characteristic.value ?: return
            if (characteristic.uuid == txUuid) queueIncoming(value) { l.takeIf { it.gatt === gatt } }
        }

        override fun onCharacteristicWrite(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
            handler.post {
                if (l.gatt !== gatt || links[l.id] !== l || characteristic.uuid != rxUuid) return@post
                if (status != BluetoothGatt.GATT_SUCCESS) drop(l) else { l.busy = false; pump(l) }
            }
        }
    }

    /* ---------------- shared ---------------- */

    private fun linkUp(id: String) {
        listener?.onLinkUp(id)
        bitChat?.onLinkUp(id)
    }

    private fun queueIncoming(bytes: ByteArray, link: () -> Link?): Boolean {
        if (!permitted() || bytes.isEmpty() || bytes.size > BleConstants.MAX_ATTRIBUTE_BYTES) return false
        if (bitChat != null && rawCallbacks.incrementAndGet() > 64) {
            rawCallbacks.decrementAndGet()
            // A dropped notification can be the middle of a raw frame. Close
            // the radio before any other callbacks can resume that stream.
            if (rawOverflow.compareAndSet(false, true)) handler.post { stop() }
            return false
        }
        val copy = bytes.copyOf()
        val posted = handler.post {
            try {
                if (!permitted()) return@post
                val target = link() ?: return@post
                if (target.ready) {
                    received(target, copy)
                } else if (bitChat != null && target.subscribing) {
                    // Some peripherals notify immediately after the CCCD write, before Android reports success.
                    if (target.earlyNotifications.size < MAX_EARLY_CHUNKS) target.earlyNotifications.addLast(copy)
                    else drop(target)
                }
            } finally {
                if (bitChat != null) rawCallbacks.decrementAndGet()
            }
        }
        if (!posted && bitChat != null) rawCallbacks.decrementAndGet()
        return posted
    }

    private fun received(l: Link, chunk: ByteArray) {
        if (!started || !l.ready || links[l.id] !== l) return
        if (bitChat != null) {
            if (!bitChat.onChunk(l.id, chunk)) {
                BleLog.add("BitChat receive stream reset")
                drop(l)
            }
            return
        }
        val bytes = try {
            l.reassembler.push(chunk)
        } catch (_: BleFramingException) {
            l.reassembler.reset()
            null
        } ?: return
        listener?.onPacket(l.id, String(bytes, Charsets.UTF_8))
    }

    /**
     * One chunk at a time; the next goes out when the radio confirms the last one. A stalled link is dropped to avoid
     * accepting a late callback as acknowledgement of the next chunk. A chunk the
     * radio refused is put back and tried again: dropping it would leave the other phone with half a packet.
     */
    private fun pump(l: Link) {
        if (l.busy || !l.ready || !permitted()) return
        val chunk = l.outbound.removeFirstOrNull() ?: return
        l.busy = true
        val mine = ++l.turn
        val ok = if (l.viaServer) notify(l, chunk) else write(l, chunk)
        if (!ok) {
            l.outbound.addFirst(chunk)
            if (++l.refusals >= 8) { drop(l); return }
            // Not accepted (the radio is busy with something else): wait the pace time and try this same chunk again.
            handler.postDelayed({ if (l.turn == mine) { l.busy = false; pump(l) } }, RETRY_CHUNK_MS)
            return
        }
        l.refusals = 0
        l.queuedBytes.release(chunk.size)
        handler.postDelayed({ if (l.busy && l.turn == mine && l.ready) drop(l) }, WRITE_TIMEOUT_MS)
    }

    private fun notify(l: Link, chunk: ByteArray): Boolean {
        val tx = txChar ?: return false
        val srv = server ?: return false
        return if (Build.VERSION.SDK_INT >= 33) {
            srv.notifyCharacteristicChanged(l.device, tx, false, chunk) == BluetoothGatt.GATT_SUCCESS
        } else {
            @Suppress("DEPRECATION")
            tx.value = chunk
            @Suppress("DEPRECATION")
            srv.notifyCharacteristicChanged(l.device, tx, false)
        }
    }

    private fun write(l: Link, chunk: ByteArray): Boolean {
        val gatt = l.gatt ?: return false
        val rx = l.rx ?: return false
        return if (Build.VERSION.SDK_INT >= 33) {
            gatt.writeCharacteristic(rx, chunk, BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE) == BluetoothGatt.GATT_SUCCESS
        } else {
            @Suppress("DEPRECATION")
            rx.writeType = BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
            @Suppress("DEPRECATION")
            rx.value = chunk
            @Suppress("DEPRECATION")
            gatt.writeCharacteristic(rx)
        }
    }

    private fun drop(l: Link, disconnectServer: Boolean = true) {
        val wasReady = l.ready
        l.ready = false
        l.subscribing = false
        l.earlyNotifications.clear()
        // Only this link's own entries: a newer link to the same phone keeps its place.
        links.remove(l.id, l)
        val wasConnecting = connecting.remove(l.id, l)
        if (bitChat != null && started && !l.viaServer && (wasReady || wasConnecting)) {
            reconnectAfter.remove(l.id)
            reconnectAfter[l.id] = SystemClock.elapsedRealtime() + BITCHAT_RECONNECT_MS
            if (reconnectAfter.size > MAX_RECONNECT_HISTORY) reconnectAfter.remove(reconnectAfter.keys.first())
        }
        runCatching { l.gatt?.disconnect() }
        runCatching { l.gatt?.close() }
        l.gatt = null
        if (l.viaServer && disconnectServer) runCatching { server?.cancelConnection(l.device) }
        if (wasReady) {
            listener?.onLinkDown(l.id)
            bitChat?.onLinkDown(l.id)
        }
    }
}
