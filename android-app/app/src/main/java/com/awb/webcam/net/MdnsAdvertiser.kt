package com.awb.webcam.net

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.util.Log

// Shouts `_awb._tcp.` into the local Wi-Fi void so `awb devices` can find this phone
class MdnsAdvertiser(private val context: Context) {
    private var nsdManager: NsdManager? = null
    private var registrationListener: NsdManager.RegistrationListener? = null

    fun start(port: Int) {
        stop()
        val mgr = context.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return
        nsdManager = mgr

        val info = NsdServiceInfo().apply {
            serviceName = "AWB-${Build.MODEL.replace(" ", "-")}"
            serviceType = "_awb._tcp."
            setPort(port)
            setAttribute("name", Build.MODEL)
            setAttribute("ver", "1")
            setAttribute("auth", "1")
        }

        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(serviceInfo: NsdServiceInfo) {
                Log.i("MdnsAdvertiser", "Registered ${serviceInfo.serviceName} on port $port")
            }

            override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                Log.w("MdnsAdvertiser", "Registration failed: $errorCode")
            }

            override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {
                Log.i("MdnsAdvertiser", "Unregistered ${serviceInfo.serviceName}")
            }

            override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                Log.w("MdnsAdvertiser", "Unregister failed: $errorCode")
            }
        }
        registrationListener = listener
        try {
            mgr.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (e: Exception) {
            Log.w("MdnsAdvertiser", "Failed to register mDNS service", e)
        }
    }

    fun stop() {
        val listener = registrationListener ?: return
        registrationListener = null
        try {
            nsdManager?.unregisterService(listener)
        } catch (_: Exception) {
        }
    }
}
