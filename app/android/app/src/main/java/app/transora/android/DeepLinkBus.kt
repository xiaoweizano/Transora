package app.transora.android

import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow

/**
 * 深链/扫码事件总线：替代原先「Activity 持有 ViewModel 引用转发」的临时方案。
 *
 * - Activity（onCreate / onNewIntent）只 `post`，不持有 ViewModel；
 * - 冷启动深链可能早于 ViewModel 创建：存入 `pending`，订阅开始时先消费，不丢不重；
 * - 已有订阅者时投递直接走 SharedFlow（buffer 满时丢最旧，深链场景可接受）。
 */
object DeepLinkBus {
    private val _events = MutableSharedFlow<String>(
        extraBufferCapacity = 8,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    val events: SharedFlow<String> = _events

    /** 冷启动暂存（无订阅者时的最近一条深链）。 */
    @Volatile
    internal var pending: String? = null

    /** 投递深链文本（transora:pair / transora://join / 扫码内容）。 */
    fun post(link: String) {
        if (_events.subscriptionCount.value == 0) {
            pending = link
        }
        _events.tryEmit(link)
    }

    /** 订阅深链：先消费冷启动 pending，再持续收集实时事件。 */
    suspend fun collect(handler: (String) -> Unit) {
        pending?.let { p ->
            pending = null
            handler(p)
        }
        _events.collect { handler(it) }
    }
}
