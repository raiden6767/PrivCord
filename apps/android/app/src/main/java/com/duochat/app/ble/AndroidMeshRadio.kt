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
class AndroidMeshRadio(private val context: Context) : MeshRadio {
    private companion object {
        val SERVICE: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ef0")
        val RX: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ef1")
        val TX: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ef2")
        val CCCD: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
        const val COMPANY_ID = 0xFFFF
        const val MAX_LINKS = 5
        const val REQUESTED_MTU = 247
        const val WRITE_TIMEOUT_MS = 3_000L
        const val RETRY_CHUNK_MS = 80L
        /** Most bytes queued for one link before [send] refuses more. */
        const val MAX_QUEUED_BYTES = 512 * 1024
        const val SCAN_WINDOW_MS = 12_000L
        const val SCAN_REST_MS = 48_000L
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
    }

    private val handler = SafeRadioHandler { stop() }
    private val manager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
    private val nodeId = ByteArray(4).also { SecureRandom().nextBytes(it) }
    private val links = java.util.concurrent.ConcurrentHashMap<String, Link>()
    /** Outgoing connections still being set up, kept so stopping the mesh can close them too. */
    private val connecting = HashMap<String, Link>()
    /** Packet size each connected central agreed; it is agreed before the central subscribes and its link exists. */
    private val serverMtu = HashMap<String, Int>()
    private var listener: MeshRadio.Listener? = null
    private var server: BluetoothGattServer? = null
    private var serverGeneration = 0
    private var txChar: BluetoothGattCharacteristic? = null
    private var advertiseCallback: AdvertiseCallback? = null
    private var scanCallback: ScanCallback? = null
    private var started = false
    private var adapterWatch: android.content.BroadcastReceiver? = null
    private var scanWaitTurn = 0
    private var scanPolicy: BleScanDto? = null

    override val linkCount: Int get() = links.values.count { it.ready }

    @Volatile private var wanted = false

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
        handler.post {
            if (wanted && this.listener === listener) { tryStart(); return@post }
            if (wanted) teardown()
            else com.duochat.app.engine.BackgroundPolicy.addListener(policyChanged)
            wanted = true
            this.listener = listener
            watchAdapter()
            tryStart()
        }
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
        serverMtu.clear()
    }

    /** Bluetooth state broadcasts and the permission flow retry startup when the radio becomes usable. */
    fun refresh() { handler.post { tryStart() } }

    private fun tryStart() {
        if (started || !wanted) return
        if (!BlePermissions.granted(context)) return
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

    override fun send(link: String, json: String): Boolean {
        val l = links[link]
        if (l == null || !l.ready) return false
        val chunks = try {
            BleFraming.chunkJson(json, BleConstants.chunkBytes(l.mtu))
        } catch (_: BleFramingException) {
            return false
        }
        // A slow neighbour must not let the queue grow without end: past the cap the whole packet is refused (never
        // part of it) and the engine treats the link as down and hands the packet on later.
        val bytes = chunks.sumOf { it.size }
        if (!l.queuedBytes.reserve(bytes)) return false
        if (!handler.post {
            if (!l.ready || links[l.id] !== l) {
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
        val generation = ++serverGeneration
        val srv = manager?.openGattServer(context, serverCallback(generation)) ?: return
        val service = BluetoothGattService(SERVICE, BluetoothGattService.SERVICE_TYPE_PRIMARY)
        service.addCharacteristic(
            BluetoothGattCharacteristic(RX, BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE or BluetoothGattCharacteristic.PROPERTY_WRITE, BluetoothGattCharacteristic.PERMISSION_WRITE),
        )
        val tx = BluetoothGattCharacteristic(TX, BluetoothGattCharacteristic.PROPERTY_NOTIFY, BluetoothGattCharacteristic.PERMISSION_READ)
        tx.addDescriptor(BluetoothGattDescriptor(CCCD, BluetoothGattDescriptor.PERMISSION_READ or BluetoothGattDescriptor.PERMISSION_WRITE))
        service.addCharacteristic(tx)
        txChar = tx
        server = srv
        if (!srv.addService(service)) {
            runCatching { srv.close() }
            server = null
            txChar = null
            val failed = ++serverGeneration
            handler.postDelayed({ if (started && server == null && serverGeneration == failed) startServer() }, SCAN_REST_MS)
            BleLog.add("mesh service registration refused")
        }
    }

    private fun serverCallback(generation: Int) = object : BluetoothGattServerCallback() {
        private fun current() = started && serverGeneration == generation && server != null

        override fun onServiceAdded(status: Int, service: BluetoothGattService) {
            handler.post {
                if (!current() || service.uuid != SERVICE) return@post
                if (status == BluetoothGatt.GATT_SUCCESS) startAdvertising()
                else {
                    runCatching { server?.close() }
                    server = null
                    txChar = null
                    val failed = ++serverGeneration
                    handler.postDelayed({ if (started && server == null && serverGeneration == failed) startServer() }, SCAN_REST_MS)
                    BleLog.add("mesh service registration failed ($status)")
                }
            }
        }

        override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) {
            handler.post {
                if (!current()) return@post
                if (newState == android.bluetooth.BluetoothProfile.STATE_DISCONNECTED) {
                    serverMtu.remove(device.address)
                    links["s:${device.address}"]?.let { drop(it) }
                }
            }
        }

        override fun onMtuChanged(device: BluetoothDevice, mtu: Int) {
            handler.post {
                if (!current()) return@post
                serverMtu[device.address] = mtu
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
                if (!current()) return@post
                val id = "s:${device.address}"
                val status = when {
                    !started || descriptor.uuid != CCCD || preparedWrite || offset != 0 || (!enable && !disable) -> BluetoothGatt.GATT_FAILURE
                    enable && links.size + connecting.size >= MAX_LINKS && !links.containsKey(id) -> BluetoothGatt.GATT_FAILURE
                    else -> BluetoothGatt.GATT_SUCCESS
                }
                if (responseNeeded) runCatching { server?.sendResponse(device, requestId, status, 0, null) }
                if (status != BluetoothGatt.GATT_SUCCESS) return@post
                if (disable) {
                    links[id]?.let { drop(it) }
                    return@post
                }
                val l = links.getOrPut(id) {
                    Link(id, device, viaServer = true).also { it.mtu = serverMtu[device.address] ?: BleConstants.DEFAULT_MTU }
                }
                if (!l.ready) {
                    l.ready = true
                    listener?.onLinkUp(id)
                }
            }
        }

        override fun onCharacteristicWriteRequest(
            device: BluetoothDevice, requestId: Int, characteristic: BluetoothGattCharacteristic, preparedWrite: Boolean,
            responseNeeded: Boolean, offset: Int, value: ByteArray,
        ) {
            val copy = value.copyOf()
            handler.post {
                if (!current()) return@post
                val link = links["s:${device.address}"]
                val valid = started && link?.ready == true && characteristic.uuid == RX && !preparedWrite && offset == 0
                if (responseNeeded) runCatching { server?.sendResponse(device, requestId, if (valid) BluetoothGatt.GATT_SUCCESS else BluetoothGatt.GATT_FAILURE, 0, null) }
                if (valid && link != null) received(link, copy)
            }
        }

        override fun onNotificationSent(device: BluetoothDevice, status: Int) {
            handler.post {
                if (!current()) return@post
                links["s:${device.address}"]?.let { if (status != BluetoothGatt.GATT_SUCCESS) drop(it) else { it.busy = false; pump(it) } }
            }
        }
    }

    private fun startAdvertising() {
        if (!started || server == null || advertiseCallback != null) return
        val advertiser = manager?.adapter?.bluetoothLeAdvertiser ?: return
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_POWER)
            .setConnectable(true)
            .setTimeout(0)
            .build()
        val data = AdvertiseData.Builder().setIncludeDeviceName(false).addServiceUuid(ParcelUuid(SERVICE)).build()
        val scanResponse = AdvertiseData.Builder().setIncludeDeviceName(false).addManufacturerData(COMPANY_ID, nodeId).build()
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
        if (!started || scanCallback != null) return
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
        val filter = ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE)).build()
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
                val theirId = result.scanRecord?.getManufacturerSpecificData(COMPANY_ID) ?: return
                // Only the phone with the smaller node id connects out, so a pair never links twice.
                if (theirId.size != nodeId.size || compare(nodeId, theirId) >= 0) return
                handler.post { if (scanCallback === this) connectTo(result.device) }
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
        if (!started || links.containsKey(id) || connecting.containsKey(id) || links.size + connecting.size >= MAX_LINKS) return
        val l = Link(id, device, viaServer = false)
        connecting[id] = l
        try {
            l.gatt = device.connectLe(context, clientCallback(l))
            if (l.gatt == null) { connecting.remove(id, l); return }
        } catch (t: Throwable) {
            android.util.Log.w("DuoChat", "Bluetooth mesh connect failed", t)
            connecting.remove(id)
            return
        }
        // An attempt that never calls back (or stalls in setup) would hold one of the few link slots for good.
        handler.postDelayed({ if (!l.ready && connecting[id] === l) drop(l) }, BleTimeouts.SETUP_MS)
    }

    private fun discover(l: Link, gatt: BluetoothGatt) {
        if (l.discovering || l.gatt !== gatt) return
        l.discovering = true
        if (!gatt.discoverServices()) {
            drop(l)
        }
    }

    private fun clientCallback(l: Link) = object : BluetoothGattCallback() {
        override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
            handler.post {
                if (l.gatt !== gatt) return@post
                if (status == BluetoothGatt.GATT_SUCCESS && newState == android.bluetooth.BluetoothProfile.STATE_CONNECTED) {
                    // Refused, or never answered on some phones: carry on with the default packet size.
                    if (!gatt.requestMtu(REQUESTED_MTU)) discover(l, gatt)
                    else handler.postDelayed({ discover(l, gatt) }, BleTimeouts.MTU_MS)
                } else {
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
                if (l.gatt !== gatt || connecting[l.id] !== l) return@post
                if (status != BluetoothGatt.GATT_SUCCESS) { drop(l); return@post }
                val service = gatt.getService(SERVICE)
                val tx = service?.getCharacteristic(TX)
                l.rx = service?.getCharacteristic(RX)
                val cccd = tx?.getDescriptor(CCCD)
                if (tx == null || l.rx == null || cccd == null) {
                    drop(l)
                    return@post
                }
                if (!gatt.setCharacteristicNotification(tx, true)) { drop(l); return@post }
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
                if (status == BluetoothGatt.GATT_SUCCESS && started && l.gatt === gatt && connecting.remove(l.id, l)) {
                    links[l.id] = l
                    l.ready = true
                    listener?.onLinkUp(l.id)
                } else {
                    drop(l)
                }
            }
        }

        override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, value: ByteArray) {
            val copy = value.copyOf()
            handler.post { if (l.gatt === gatt && characteristic.uuid == TX) received(l, copy) }
        }

        @Deprecated("Kept for API 31 and older")
        override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic) {
            @Suppress("DEPRECATION")
            val copy = characteristic.value?.copyOf() ?: return
            handler.post { if (l.gatt === gatt && characteristic.uuid == TX) received(l, copy) }
        }

        override fun onCharacteristicWrite(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
            handler.post {
                if (l.gatt !== gatt || links[l.id] !== l || characteristic.uuid != RX) return@post
                if (status != BluetoothGatt.GATT_SUCCESS) drop(l) else { l.busy = false; pump(l) }
            }
        }
    }

    /* ---------------- shared ---------------- */

    private fun received(l: Link, chunk: ByteArray) {
        if (!started || !l.ready || links[l.id] !== l) return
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
        if (l.busy || !l.ready) return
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

    private fun drop(l: Link) {
        val wasReady = l.ready
        l.ready = false
        // Only this link's own entries: a newer link to the same phone keeps its place.
        links.remove(l.id, l)
        connecting.remove(l.id, l)
        runCatching { l.gatt?.disconnect() }
        runCatching { l.gatt?.close() }
        l.gatt = null
        if (l.viaServer) runCatching { server?.cancelConnection(l.device) }
        if (wasReady) listener?.onLinkDown(l.id)
    }
}
