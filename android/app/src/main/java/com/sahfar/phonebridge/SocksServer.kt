package com.sahfar.phonebridge

import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.UnknownHostException
import java.util.concurrent.atomic.AtomicLong
import kotlin.concurrent.thread

/**
 * Minimal SOCKS5 server (no auth, CONNECT only).
 *
 * Every outgoing connection is an ordinary socket of THIS app, so Android
 * routes it through whatever VPN is active, exactly like any other app.
 * Domain names are resolved here on the phone, so DNS also goes through the VPN.
 *
 * A CONNECT to 127.0.0.1:[UDPGW_PORT] is not forwarded anywhere: that stream
 * becomes a UDP gateway ([Udpgw]) so UDP works over a TCP-only link (adb forward).
 *
 * @param lan when true, also listen on all interfaces so devices on this
 *            phone's hotspot / Wi-Fi can use it as a SOCKS5 proxy.
 */
class SocksServer(private val port: Int, private val lan: Boolean) {

    companion object {
        const val UDPGW_PORT = 7300
        private const val CONNECT_TIMEOUT_MS = 10_000
    }

    @Volatile private var server: ServerSocket? = null

    fun start() {
        val ss = ServerSocket()
        ss.reuseAddress = true
        val bindAddr = if (lan) InetAddress.getByName("0.0.0.0") else InetAddress.getByName("127.0.0.1")
        ss.bind(InetSocketAddress(bindAddr, port), 256)
        server = ss
        thread(name = "socks-accept", isDaemon = true) {
            while (!ss.isClosed) {
                val client = try { ss.accept() } catch (e: IOException) { break }
                thread(name = "socks-conn", isDaemon = true) { handle(client) }
            }
        }
    }

    fun stop() {
        try { server?.close() } catch (_: IOException) {}
        server = null
    }

    private fun handle(client: Socket) {
        Stats.connections.incrementAndGet()
        var remote: Socket? = null
        try {
            client.tcpNoDelay = true
            client.soTimeout = 30_000
            val inp = DataInputStream(BufferedInputStream(client.getInputStream(), 32 * 1024))
            val out = client.getOutputStream()

            // greeting: VER NMETHODS METHODS...
            if (inp.readUnsignedByte() != 5) return
            val nMethods = inp.readUnsignedByte()
            inp.readFully(ByteArray(nMethods))
            out.write(byteArrayOf(5, 0))
            out.flush()

            // request: VER CMD RSV ATYP DST.ADDR DST.PORT
            if (inp.readUnsignedByte() != 5) return
            val cmd = inp.readUnsignedByte()
            inp.readUnsignedByte()
            val host: String = when (inp.readUnsignedByte()) {
                1 -> ByteArray(4).also { inp.readFully(it) }.let { InetAddress.getByAddress(it).hostAddress!! }
                3 -> ByteArray(inp.readUnsignedByte()).also { inp.readFully(it) }.toString(Charsets.US_ASCII)
                4 -> ByteArray(16).also { inp.readFully(it) }.let { InetAddress.getByAddress(it).hostAddress!! }
                else -> { reply(out, 8); return }
            }
            val port = inp.readUnsignedShort()
            if (cmd != 1) { reply(out, 7); return }

            if (port == UDPGW_PORT && host == "127.0.0.1") {
                reply(out, 0)
                client.soTimeout = 0
                Udpgw(inp, out).run()
                return
            }

            val r = Socket()
            remote = r
            try {
                r.connect(InetSocketAddress(host, port), CONNECT_TIMEOUT_MS)
            } catch (e: UnknownHostException) {
                reply(out, 4); return
            } catch (e: IOException) {
                reply(out, 5); return
            }
            r.tcpNoDelay = true
            reply(out, 0)
            client.soTimeout = 0
            relay(client, inp, r)
        } catch (_: Exception) {
        } finally {
            closeQuietly(remote)
            closeQuietly(client)
            Stats.connections.decrementAndGet()
        }
    }

    private fun reply(out: OutputStream, code: Int) {
        out.write(byteArrayOf(5, code.toByte(), 0, 1, 0, 0, 0, 0, 0, 0))
        out.flush()
    }

    private fun relay(client: Socket, clientIn: InputStream, remote: Socket) {
        val upstream = thread(name = "socks-up", isDaemon = true) {
            pump(clientIn, remote.getOutputStream(), Stats.up)
            try { remote.shutdownOutput() } catch (_: IOException) {}
        }
        pump(remote.getInputStream(), client.getOutputStream(), Stats.down)
        try { client.shutdownOutput() } catch (_: IOException) {}
        upstream.join(60_000)
    }

    private fun pump(from: InputStream, to: OutputStream, counter: AtomicLong) {
        val buf = ByteArray(32 * 1024)
        try {
            while (true) {
                val n = from.read(buf)
                if (n < 0) break
                to.write(buf, 0, n)
                to.flush()
                counter.addAndGet(n.toLong())
            }
        } catch (_: IOException) {}
    }

    private fun closeQuietly(s: Socket?) {
        try { s?.close() } catch (_: IOException) {}
    }
}
