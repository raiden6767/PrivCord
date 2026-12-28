package com.duochat.app.data

import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import org.json.JSONObject

@ConsistentCopyVisibility
data class DonnyConnection private constructor(
    val endpoint: String,
    val model: String,
    val apiKey: String,
) {
    override fun toString(): String = "DonnyConnection(configured)"

    internal fun toJson(): JSONObject = JSONObject()
        .put("endpoint", endpoint)
        .put("model", model)
        .put("apiKey", apiKey)

    companion object {
        internal fun configure(
            endpoint: String,
            model: String,
            apiKey: String,
            previous: DonnyConnection? = null,
        ): DonnyConnection? {
            val url = endpoint.trim().takeIf { it.length <= 1024 }?.toHttpUrlOrNull() ?: return null
            val loopback = url.host in setOf("localhost", "127.0.0.1", "::1")
            if ((!url.isHttps && !loopback) || url.username.isNotEmpty() || url.password.isNotEmpty()
                || url.query != null || url.fragment != null
            ) return null

            val canonical = url.toString().trimEnd('/')
            val name = model.trim()
            val key = apiKey.trim().ifEmpty { previous?.takeIf { it.endpoint == canonical }?.apiKey.orEmpty() }
            if (name.length !in 1..200 || name.any { it.isISOControl() }
                || key.length > 4096 || key.any { it !in '!'..'~' }
            ) return null
            return DonnyConnection(canonical, name, key)
        }

        internal fun fromJson(json: JSONObject): DonnyConnection? =
            configure(json.optString("endpoint"), json.optString("model"), json.optString("apiKey"))
    }
}
