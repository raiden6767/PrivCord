package com.duochat.app.ble

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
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
import java.util.UUID

/**
 * Bluetooth LE transport (docs/BLE_TRANSPORT.md). UNTESTED ON HARDWARE: this file has only been
 * reviewed against the Android API, never compiled or run on a device.
 *
 * Carries the same JSON frames as WebRtcTransport and mirrors its surface (isOpen, sendJson,
 * onOpen/onClose/onFrame/onError, close). Both GATT roles are implemented:
 *  - peripheral: always advertises the rotating tag and hosts the GATT service;
 *  - central: scans for the contact's tag and connects, only if [initiateAsCentral] is true
 *    (callers pass `ownUid < peerUid` so two phones never connect to each other twice).
 * The first link that finishes setup wins; any second link is dropped.
 */
object BleConstants {
    val SERVICE_UUID: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ee7")
    /** Central writes (without response) here. */
    val RX_UUID: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ee8")
    /** Peripheral notifies here. */
    val TX_UUID: UUID = UUID.fromString("fee43cae-8420-4563-8172-f73479794ee9")
    val CCCD_UUID: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
    /** Bluetooth SIG company id reserved for testing; the 8-byte tag is the manufacturer data. */
    const val COMPANY_ID = 0xFFFF
    const val REQUESTED_MTU = 517
    /** ATT header overhead subtracted from the MTU to get the usable write/notify size. */
    const val ATT_OVERHEAD = 3
    const val DEFAULT_MTU = 23
    /**
     * The most Android lets one write or notification carry: 512 bytes (the largest attribute value). An MTU of 517
     * would otherwise give 514-byte chunks, which Android rejects ("value should not be longer than max length of an
     * attribute value") and the link stops.
     */
    const val MAX_ATTRIBUTE_BYTES = 512

    /** How big one chunk may be on a link with this [mtu]. */
    fun chunkBytes(mtu: Int): Int = (mtu - ATT_OVERHEAD).coerceIn(BleFraming.MIN_CHUNK_BYTES, MAX_ATTRIBUTE_BYTES)
}

/** The radio link under [SecureBleLink]: a faked pair of these makes the secure handshake testable without hardware. */
interface RawLink {
    val isOpen: Boolean
    fun start()
    fun sendJson(value: String): Boolean
    fun close()
}

class BleTransport(
    context: Context,
    /** 32-byte ECDH secret shared with the pinned contact; used only to derive tags. */
    private val secretProvider: () -> ByteArray,
    private val initiateAsCentral: Boolean,
    private val handlers: Handlers,
) : RawLink {
    private val context: Context = context

    interface Handlers {
        fun onOpen()
        fun onClose()
        fun onFrame(data: String)
        fun onError(message: String)
    }

    private val handler = SafeRadioHandler { t ->
        fail("Bluetooth stopped: ${t.message ?: t.javaClass.simpleName}")
        close()
    }
    private val manager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
    private val adapter: BluetoothAdapter? get() = manager?.adapter

    private var started = false
    private var gattServer: BluetoothGattServer? = null
    private var txCharacteristic: BluetoothGattCharacteristic? = null
    private var serverDevice: BluetoothDevice? = null
    private var clientGatt: BluetoothGatt? = null
    private var clientRx: BluetoothGattCharacteristic? = null
    private var scanCallback: ScanCallback? = null
    private var advertiseCallback: AdvertiseCallback? = null

    // Reliability (BleReliability.kt): growing waits between connection attempts, retries for a busy radio, and turn
    // numbers so a timer from an earlier attempt can never act on a later one.
    private val rescan = Backoff()
    private val busyRetry = BusyRetry()
    private var rescanTurn = 0
    private var scanWaitTurn = 0
    private var setupTurn = 0
    private var mtuTurn = 0
    private var discovering = false
    private var adapterWatch: android.content.BroadcastReceiver? = null

    private val reassembler = BleReassembler()
    private val outbound = ArrayDeque<ByteArray>()
    private var writeBusy = false
    private val MAX_QUEUED_BYTES = 512 * 1024
    @Volatile private var queued = BleQueueBudget(MAX_QUEUED_BYTES)
    @Volatile private var mtu = BleConstants.DEFAULT_MTU
    private var role: Role? = null

    private enum class Role { PERIPHERAL, CENTRAL }

    @Volatile
    override var isOpen: Boolean = false
        private set

    /** Max bytes per chunk (header included) for the active link. */
    private val maxChunk: Int get() = BleConstants.chunkBytes(mtu)

    fun hasPermissions(): Boolean = BlePermissions.granted(context)

    /** Start advertising (and scanning if allowed). Safe to call once; call [close] to stop. */
    @SuppressLint("MissingPermission")
    override fun start() {
        handler.post {
            if (started) return@post
            started = true
            // A radio call that throws (a vendor Bluetooth stack, a permission revoked mid-way) must turn Bluetooth off for
            // this friend, never take the whole app down: Bluetooth starts on its own at launch, so a crash here repeats.
            try {
                if (!hasPermissions()) {
                    val permission = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) "Nearby devices" else "Location"
                    fail("Bluetooth permission was removed. Allow $permission in Android Settings to connect.")
                    return@post close()
                }
                val bt = adapter
                if (bt == null || !bt.isEnabled) {
                    fail("Bluetooth is off or unavailable. Turn it on, then try again.")
                    return@post close()
                }
                watchAdapter()
                startGattServer()
                if (initiateAsCentral) startScan()
            } catch (t: Throwable) {
                android.util.Log.w("DuoChat", "Bluetooth link could not start", t)
                fail("Bluetooth could not start: ${t.message ?: t.javaClass.simpleName}")
                close()
            }
        }
    }

    /** Queues the JSON frame as ordered chunks. Returns false if no link is open or the frame is invalid. */
    override fun sendJson(value: String): Boolean {
        val budget = queued
        if (!isOpen) return false
        val chunks = try {
            BleFraming.chunkJson(value, maxChunk)
        } catch (_: BleFramingException) {
            return false
        }
        if (budget !== queued || !isOpen) return false
        val bytes = chunks.sumOf { it.size }
        if (!budget.reserve(bytes)) return false
        if (!handler.post {
            if (!isOpen || budget !== queued) {
                budget.release(bytes)
                return@post
            }
            outbound.addAll(chunks)
            pump()
        }) {
            budget.release(bytes)
            return false
        }
        return true
    }

    @SuppressLint("MissingPermission")
    override fun close() {
        handler.post {
            val wasStarted = started
            started = false
            adapterWatch?.let { runCatching { context.unregisterReceiver(it) } }
            adapterWatch = null
            stopScan()
            stopAdvertising()
            try { clientGatt?.disconnect(); clientGatt?.close() } catch (_: Exception) {}
            clientGatt = null
            clientRx = null
            try { serverDevice?.let { gattServer?.cancelConnection(it) } } catch (_: Exception) {}
            try { gattServer?.close() } catch (_: Exception) {}
            gattServer = null
            txCharacteristic = null
            serverDevice = null
            resetLink()
            if (wasStarted) handlers.onClose()
        }
    }

    // ---- shared link state -------------------------------------------------------------------

    private fun resetLink() {
        isOpen = false
        role = null
        mtu = BleConstants.DEFAULT_MTU
        outbound.clear()
        queued = BleQueueBudget(MAX_QUEUED_BYTES)
        writeTurn++
        busyRetry.reset()
        writeBusy = false
        reassembler.reset()
    }

    private fun linkOpened(newRole: Role) {
        if (isOpen) return
        role = newRole
        isOpen = true
        rescan.reset()
        stopScan()
        handlers.onOpen()
    }

    private fun linkLost(lostRole: Role) {
        if (role != lostRole) return
        val wasOpen = isOpen
        resetLink()
        if (wasOpen) handlers.onClose()
        // Advertising carries on, so the contact can reconnect; the scanning side looks again after a short wait.
        if (lostRole == Role.CENTRAL) scheduleRescan()
    }

    /** Scan again after a growing wait: retrying at once after a failure runs into Android's scan limit. */
    private fun scheduleRescan() {
        if (!started || !initiateAsCentral) return
        val turn = ++rescanTurn
        handler.postDelayed({ if (started && !isOpen && clientGatt == null && rescanTurn == turn) startScan() }, rescan.next())
    }

    /** Gives up on the current outgoing connection (it failed or stalled) and looks again later. */
    @SuppressLint("MissingPermission")
    private fun dropClient(gatt: BluetoothGatt) {
        // close() as well as disconnect(): an unclosed connection keeps one of the phone's few Bluetooth client slots.
        runCatching { gatt.disconnect() }
        runCatching { gatt.close() }
        if (gatt !== clientGatt) return
        clientGatt = null
        clientRx = null
        discovering = false
        if (role == Role.CENTRAL) linkLost(Role.CENTRAL) else scheduleRescan()
    }

    /** Bluetooth switched off ends the link at once (instead of leaving it dead); the engine connects again when it is back. */
    private fun watchAdapter() {
        val receiver = object : android.content.BroadcastReceiver() {
            override fun onReceive(c: Context, intent: android.content.Intent) {
                val state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR)
                if (state == BluetoothAdapter.STATE_TURNING_OFF || state == BluetoothAdapter.STATE_OFF) {
                    handler.post {
                        if (!started || runCatching { adapter?.isEnabled }.getOrDefault(false) == true) return@post
                        fail("Bluetooth was turned off. Turn it on, then try again.")
                        close()
                    }
                }
            }
        }
        androidx.core.content.ContextCompat.registerReceiver(
            context, receiver, android.content.IntentFilter(BluetoothAdapter.ACTION_STATE_CHANGED),
            // This protected broadcast can be sent by the Bluetooth process, which has its own UID.
            androidx.core.content.ContextCompat.RECEIVER_EXPORTED,
        )
        adapterWatch = receiver
    }

    private fun fail(message: String) {
        BleLog.add(message)
        handlers.onError(message)
    }

    /** Runs a radio call; if it throws, this link closes with a message instead of crashing the app. */
    private inline fun radio(block: () -> Unit) {
        try {
            block()
        } catch (t: Throwable) {
            android.util.Log.w("DuoChat", "Bluetooth call failed", t)
            fail("Bluetooth stopped: ${t.message ?: t.javaClass.simpleName}")
            close()
        }
    }

    private fun onChunk(bytes: ByteArray) {
        try {
            reassembler.push(bytes)?.let { handlers.onFrame(String(it, Charsets.UTF_8)) }
        } catch (e: BleFramingException) {
            fail("Bluetooth framing error: ${e.message}")
        }
    }

    /** Sends the next queued chunk; the next one waits for the platform's completion callback. */
    @SuppressLint("MissingPermission")
    private fun pump() {
        if (writeBusy || outbound.isEmpty() || !isOpen) return
        val chunk = outbound.first()
        val ok = when (role) {
            Role.CENTRAL -> writeCentral(chunk)
            Role.PERIPHERAL -> notifyPeripheral(chunk)
            null -> false
        }
        if (ok) {
            busyRetry.reset()
            outbound.removeFirst()
            queued.release(chunk.size)
            writeBusy = true
            // If the radio never reports this write as done, the link would stall for good: release it after a while.
            val turn = ++writeTurn
            handler.postDelayed({
                if (writeBusy && writeTurn == turn) {
                    isOpen = false
                    fail("Bluetooth write timed out.")
                    close()
                }
            }, WRITE_WATCHDOG_MS)
        } else {
            // The radio would not take it right now (usually still busy with the last one): try the same chunk again
            // shortly, and only treat the link as broken after several refusals in a row.
            val wait = busyRetry.next()
            if (wait == null) {
                fail("Bluetooth write failed.")
                close()
            } else {
                val turn = ++writeTurn
                handler.postDelayed({ if (writeTurn == turn) pump() }, wait)
            }
        }
    }

    private var writeTurn = 0
    private val WRITE_WATCHDOG_MS = 3_000L

    private fun writeDone() {
        writeBusy = false
        pump()
    }

    @SuppressLint("MissingPermission")
    private fun writeCentral(chunk: ByteArray): Boolean {
        val gatt = clientGatt ?: return false
        val rx = clientRx ?: return false
        return if (Build.VERSION.SDK_INT >= 33) {
            gatt.writeCharacteristic(rx, chunk, BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE) == 0 // BluetoothStatusCodes.SUCCESS
        } else {
            @Suppress("DEPRECATION")
            run {
                rx.writeType = BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
                rx.value = chunk
                gatt.writeCharacteristic(rx)
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun notifyPeripheral(chunk: ByteArray): Boolean {
        val server = gattServer ?: return false
        val tx = txCharacteristic ?: return false
        val device = serverDevice ?: return false
        return if (Build.VERSION.SDK_INT >= 33) {
            server.notifyCharacteristicChanged(device, tx, false, chunk) == 0 // BluetoothStatusCodes.SUCCESS
        } else {
            @Suppress("DEPRECATION")
            run {
                tx.value = chunk
                server.notifyCharacteristicChanged(device, tx, false)
            }
        }
    }

    // ---- tag advertising ---------------------------------------------------------------------

    private fun currentTag(): ByteArray = BleTag.tag(secretProvider(), BleTag.epoch(System.currentTimeMillis()))

    @SuppressLint("MissingPermission")
    private fun startAdvertising() {
        val advertiser = adapter?.bluetoothLeAdvertiser ?: return fail("This phone cannot advertise over Bluetooth LE.")
        stopAdvertising()
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_BALANCED)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            .setConnectable(true)
            .build()
        // Only the rotating tag: no device name and no service UUID, so strangers cannot recognize DuoChat.
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .setIncludeTxPowerLevel(false)
            .addManufacturerData(BleConstants.COMPANY_ID, currentTag())
            .build()
        val callback = object : AdvertiseCallback() {
            override fun onStartSuccess(settingsInEffect: AdvertiseSettings?) {
                BleLog.add("advertising: started")
            }

            override fun onStartFailure(errorCode: Int) {
                handler.post { if (advertiseCallback === this && started) fail("Bluetooth advertising failed (${BleLog.advertiseFailure(errorCode)}).") }
            }
        }
        advertiseCallback = callback
        advertiser.startAdvertising(settings, data, callback)
        // Re-advertise with the next tag when the epoch rolls over.
        val epochMs = BleTag.EPOCH_SECONDS * 1000
        val untilNext = epochMs - (System.currentTimeMillis() % epochMs) + 1000
        handler.postDelayed({ if (started && advertiseCallback === callback) radio { startAdvertising() } }, untilNext)
    }

    @SuppressLint("MissingPermission")
    private fun stopAdvertising() {
        val callback = advertiseCallback ?: return
        try { adapter?.bluetoothLeAdvertiser?.stopAdvertising(callback) } catch (_: Exception) {}
        advertiseCallback = null
    }

    // ---- peripheral (GATT server) role -------------------------------------------------------

    @SuppressLint("MissingPermission")
    private fun startGattServer() {
        val server = manager?.openGattServer(context, serverCallback) ?: return fail("Could not open the Bluetooth GATT server.")
        gattServer = server
        val service = BluetoothGattService(BleConstants.SERVICE_UUID, BluetoothGattService.SERVICE_TYPE_PRIMARY)
        val rx = BluetoothGattCharacteristic(
            BleConstants.RX_UUID,
            BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE,
            BluetoothGattCharacteristic.PERMISSION_WRITE,
        )
        val tx = BluetoothGattCharacteristic(
            BleConstants.TX_UUID,
            BluetoothGattCharacteristic.PROPERTY_NOTIFY,
            0,
        )
        tx.addDescriptor(
            BluetoothGattDescriptor(
                BleConstants.CCCD_UUID,
                BluetoothGattDescriptor.PERMISSION_READ or BluetoothGattDescriptor.PERMISSION_WRITE,
            ),
        )
        service.addCharacteristic(rx)
        service.addCharacteristic(tx)
        txCharacteristic = tx
        if (!server.addService(service)) fail("Bluetooth could not register the nearby connection.")
    }

    private val serverCallback = object : BluetoothGattServerCallback() {
        override fun onServiceAdded(status: Int, service: BluetoothGattService) {
            handler.post {
                if (!started || service.uuid != BleConstants.SERVICE_UUID || gattServer == null) return@post
                if (status == BluetoothGatt.GATT_SUCCESS) radio { startAdvertising() }
                else fail("Bluetooth could not register the nearby connection (status $status).")
            }
        }

        @SuppressLint("MissingPermission")
        override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) {
            handler.post {
                if (newState == BluetoothProfile.STATE_CONNECTED) {
                    // One link at a time: refuse a second central while another link exists.
                    if (isOpen || serverDevice != null) {
                        try { gattServer?.cancelConnection(device) } catch (_: Exception) {}
                    } else {
                        serverDevice = device
                        // A phone that connects but never finishes setting up would hold the only slot for good.
                        val turn = ++setupTurn
                        handler.postDelayed({
                            if (setupTurn == turn && serverDevice?.address == device.address && !isOpen) {
                                runCatching { gattServer?.cancelConnection(device) }
                                serverDevice = null
                            }
                        }, BleTimeouts.SETUP_MS)
                    }
                } else if (device.address == serverDevice?.address) {
                    serverDevice = null
                    linkLost(Role.PERIPHERAL)
                }
            }
        }

        override fun onMtuChanged(device: BluetoothDevice, newMtu: Int) {
            handler.post { if (device.address == serverDevice?.address) mtu = newMtu }
        }

        @SuppressLint("MissingPermission")
        override fun onCharacteristicWriteRequest(
            device: BluetoothDevice,
            requestId: Int,
            characteristic: BluetoothGattCharacteristic,
            preparedWrite: Boolean,
            responseNeeded: Boolean,
            offset: Int,
            value: ByteArray,
        ) {
            val copy = value.copyOf()
            handler.post {
                val valid = device.address == serverDevice?.address && characteristic.uuid == BleConstants.RX_UUID &&
                    isOpen && role == Role.PERIPHERAL && !preparedWrite && offset == 0
                if (responseNeeded) runCatching {
                    gattServer?.sendResponse(device, requestId, if (valid) BluetoothGatt.GATT_SUCCESS else BluetoothGatt.GATT_FAILURE, 0, null)
                }
                if (valid) onChunk(copy)
            }
        }

        @SuppressLint("MissingPermission")
        override fun onDescriptorWriteRequest(
            device: BluetoothDevice,
            requestId: Int,
            descriptor: BluetoothGattDescriptor,
            preparedWrite: Boolean,
            responseNeeded: Boolean,
            offset: Int,
            value: ByteArray,
        ) {
            val enabled = value.contentEquals(BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE)
            val disabled = value.contentEquals(BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE)
            handler.post {
                val valid = started && descriptor.uuid == BleConstants.CCCD_UUID && device.address == serverDevice?.address &&
                    !preparedWrite && offset == 0 && (enabled || disabled)
                if (responseNeeded) runCatching {
                    gattServer?.sendResponse(device, requestId, if (valid) BluetoothGatt.GATT_SUCCESS else BluetoothGatt.GATT_FAILURE, 0, null)
                }
                if (valid) {
                    if (enabled) linkOpened(Role.PERIPHERAL) else linkLost(Role.PERIPHERAL)
                }
            }
        }

        override fun onNotificationSent(device: BluetoothDevice, status: Int) {
            handler.post {
                if (role != Role.PERIPHERAL || device.address != serverDevice?.address) return@post
                if (status != 0) {
                    fail("Bluetooth notification failed (status $status).")
                    close()
                } else {
                    writeDone()
                }
            }
        }
    }

    // ---- central (GATT client) role ----------------------------------------------------------

    @SuppressLint("MissingPermission")
    private fun startScan() {
        val scanner = adapter?.bluetoothLeScanner ?: return fail("This phone cannot scan over Bluetooth LE.")
        stopScan()
        val wait = ScanLimiter.shared.reserve(android.os.SystemClock.elapsedRealtime())
        if (wait > 0) {
            val turn = ++scanWaitTurn
            handler.postDelayed({ if (started && !isOpen && clientGatt == null && scanWaitTurn == turn) startScan() }, wait)
            return
        }
        val tags = BleTag.acceptTags(secretProvider(), System.currentTimeMillis())
        val filters = tags.map { tag ->
            ScanFilter.Builder().setManufacturerData(BleConstants.COMPANY_ID, tag).build()
        }
        val settings = ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_BALANCED).build()
        BleLog.add("scanning: looking for ${tags.size} tag(s)")
        val callback = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                handler.post {
                    if (scanCallback !== this || !started || isOpen || clientGatt != null) return@post
                    val data = result.scanRecord?.getManufacturerSpecificData(BleConstants.COMPANY_ID) ?: return@post
                    if (tags.none { it.contentEquals(data) }) return@post
                    BleLog.add("scanning: saw the friend's tag, connecting")
                    stopScan()
                    radio {
                        val gatt = result.device.connectLe(context, clientCallback)
                        if (gatt == null) {
                            fail("Bluetooth could not open the nearby connection. Trying again.")
                            scheduleRescan()
                            return@radio
                        }
                        clientGatt = gatt
                        discovering = false
                        // Some phones never call back on a connection attempt, or stall half-way through setup.
                        val turn = ++setupTurn
                        handler.postDelayed({
                            if (setupTurn == turn && clientGatt === gatt && !isOpen) {
                                fail("Bluetooth connection timed out. Trying again.")
                                dropClient(gatt)
                            }
                        }, BleTimeouts.SETUP_MS)
                    }
                }
            }

            override fun onScanFailed(errorCode: Int) {
                handler.post {
                    if (scanCallback !== this) return@post
                    stopScan()
                    fail("Bluetooth scan failed (${BleLog.scanFailure(errorCode)}). Trying again.")
                    scheduleRescan()
                }
            }
        }
        scanCallback = callback
        scanner.startScan(filters, settings, callback)
        // Tags rotate: restart the scan with a fresh accept window every epoch while not connected.
        handler.postDelayed({ if (started && !isOpen && scanCallback === callback) radio { startScan() } }, BleTag.EPOCH_SECONDS * 1000)
    }

    @SuppressLint("MissingPermission")
    private fun stopScan() {
        val callback = scanCallback ?: return
        try { adapter?.bluetoothLeScanner?.stopScan(callback) } catch (_: Exception) {}
        scanCallback = null
    }

    @SuppressLint("MissingPermission")
    private fun discover(gatt: BluetoothGatt) {
        if (discovering || gatt !== clientGatt) return
        discovering = true
        if (!gatt.discoverServices()) {
            fail("Bluetooth could not read the nearby device. Trying again.")
            dropClient(gatt)
        }
    }

    private val clientCallback = object : BluetoothGattCallback() {
        @SuppressLint("MissingPermission")
        override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
            handler.post {
                if (gatt !== clientGatt) return@post
                BleLog.add("connection: state $newState, status $status")
                if (newState == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
                    // A refused request (or a phone that never answers it) must not stall setup: carry on with the
                    // default packet size.
                    if (!gatt.requestMtu(BleConstants.REQUESTED_MTU)) {
                        discover(gatt)
                    } else {
                        val turn = ++mtuTurn
                        handler.postDelayed({ if (mtuTurn == turn && gatt === clientGatt) discover(gatt) }, BleTimeouts.MTU_MS)
                    }
                } else {
                    // Includes the common status 133 (GATT_ERROR): close, and look again after a growing wait.
                    dropClient(gatt)
                }
            }
        }

        @SuppressLint("MissingPermission")
        override fun onMtuChanged(gatt: BluetoothGatt, newMtu: Int, status: Int) {
            handler.post {
                if (gatt !== clientGatt) return@post
                mtuTurn++
                if (status == BluetoothGatt.GATT_SUCCESS) mtu = newMtu
                discover(gatt)
            }
        }

        @SuppressLint("MissingPermission")
        override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
            handler.post {
                if (gatt !== clientGatt) return@post
                val service = gatt.getService(BleConstants.SERVICE_UUID)
                val rx = service?.getCharacteristic(BleConstants.RX_UUID)
                val tx = service?.getCharacteristic(BleConstants.TX_UUID)
                val cccd = tx?.getDescriptor(BleConstants.CCCD_UUID)
                if (status != BluetoothGatt.GATT_SUCCESS || rx == null || tx == null || cccd == null) {
                    fail("The nearby device is not a PrivCord Bluetooth peer.")
                    dropClient(gatt)
                    return@post
                }
                clientRx = rx
                if (!gatt.setCharacteristicNotification(tx, true)) {
                    fail("Bluetooth could not enable notifications. Trying again.")
                    dropClient(gatt)
                    return@post
                }
                val subscribed = if (Build.VERSION.SDK_INT >= 33) {
                    gatt.writeDescriptor(cccd, BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE) == 0
                } else {
                    @Suppress("DEPRECATION")
                    run {
                        cccd.value = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
                        gatt.writeDescriptor(cccd)
                    }
                }
                if (!subscribed) {
                    fail("Bluetooth could not subscribe to the nearby device. Trying again.")
                    dropClient(gatt)
                }
            }
        }

        override fun onDescriptorWrite(gatt: BluetoothGatt, descriptor: BluetoothGattDescriptor, status: Int) {
            handler.post {
                if (gatt !== clientGatt) return@post
                if (status == BluetoothGatt.GATT_SUCCESS && descriptor.uuid == BleConstants.CCCD_UUID) {
                    linkOpened(Role.CENTRAL)
                } else {
                    fail("Could not subscribe to the Bluetooth peer (status $status).")
                    dropClient(gatt)
                }
            }
        }

        // API 33+
        override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, value: ByteArray) {
            val copy = value.copyOf()
            handler.post {
                if (gatt === clientGatt && characteristic.uuid == BleConstants.TX_UUID) onChunk(copy)
            }
        }

        // API < 33
        @Suppress("DEPRECATION", "OVERRIDE_DEPRECATION")
        override fun onCharacteristicChanged(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic) {
            val copy = characteristic.value?.copyOf() ?: return
            handler.post {
                if (gatt === clientGatt && characteristic.uuid == BleConstants.TX_UUID) onChunk(copy)
            }
        }

        override fun onCharacteristicWrite(gatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
            handler.post {
                if (gatt !== clientGatt || role != Role.CENTRAL || characteristic.uuid != BleConstants.RX_UUID) return@post
                if (status != BluetoothGatt.GATT_SUCCESS) {
                    fail("Bluetooth write failed (status $status).")
                    close()
                } else {
                    writeDone()
                }
            }
        }
    }
}
