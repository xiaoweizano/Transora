package app.transora.android

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** 深链事件总线：冷启动 pending、实时事件、不重不漏。 */
class DeepLinkBusTest {

    private fun reset() {
        DeepLinkBus.pending = null
    }

    @Test
    fun pendingKeepsLatestWhenNoSubscriber() {
        reset()
        DeepLinkBus.post("transora:pair?d=a&c=1")
        DeepLinkBus.post("transora:pair?d=b&c=2")
        assertEquals("transora:pair?d=b&c=2", DeepLinkBus.pending)
    }

    @Test
    fun coldStartPendingConsumedThenLiveEvents() = runTest {
        reset()
        DeepLinkBus.post("link-cold")
        val received = mutableListOf<String>()
        val job = launch(start = CoroutineStart.UNDISPATCHED) {
            DeepLinkBus.collect { received.add(it) }
        }
        // UNDISPATCHED 启动：pending 在首次挂起前已消费
        assertEquals(listOf("link-cold"), received)
        assertNull("订阅后 pending 应清空", DeepLinkBus.pending)

        // 实时事件：订阅者存在 → 不再写 pending，直接走 SharedFlow
        DeepLinkBus.post("link-live")
        testScheduler.advanceUntilIdle()
        assertEquals(listOf("link-cold", "link-live"), received)
        assertNull(DeepLinkBus.pending)
        job.cancel()
    }
}
