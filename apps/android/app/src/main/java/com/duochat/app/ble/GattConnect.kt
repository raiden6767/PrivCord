package com.duochat.app.ble

import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGattCallback
import android.content.Context

/**
 * Opens a GATT connection over Bluetooth LE. The one place that calls the Context-based `connectGatt`.
 *
 * Android 17 (API 37) deprecates it for `BluetoothGattConnectionSettings` + an Executor, but that call exists only
 * there, runs the callbacks on the executor instead of Android's own thread, and has no equivalent on the Android 8-16
 * phones that make up every device we support. The old call still works on every version, so it stays, behind this
 * single function: switching later means changing one place (and testing the callback threading on real hardware).
 */
@SuppressLint("MissingPermission")
@Suppress("DEPRECATION")
internal fun BluetoothDevice.connectLe(context: Context, callback: BluetoothGattCallback) =
    connectGatt(context, false, callback, BluetoothDevice.TRANSPORT_LE)
