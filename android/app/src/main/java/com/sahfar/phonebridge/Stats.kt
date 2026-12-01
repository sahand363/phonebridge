package com.sahfar.phonebridge

import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/** Live counters shown in the app (bytes seen by the proxy). */
object Stats {
    val up = AtomicLong()
    val down = AtomicLong()
    val connections = AtomicInteger()
}
