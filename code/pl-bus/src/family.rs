//! 通道家族的声明、身份与键。
//!
//! [`ChannelFamily`] 是一次 [`channel_family!`](crate::channel_family) 声明产生
//! 的静态描述：它绑定一个唯一的家族身份、键类型 `K`、消息类型 `T` 与交付
//! 策略 `P`，本身不持有任何通道或注册表状态。[`ChannelFamily::at`] 只构造
//! [`ChannelKey`]：不分配、不查表、不创建通道；真正的通道由
//! [`Bus`](crate::Bus) 在首次订阅时惰性创建。
//!
//! 家族身份由声明内部的私有 marker 类型与键、消息、策略、容量一起派生：
//! 相同 `K`/`T` 的两个声明仍然隔离。`TypeId` 不作为跨语言或线协议标识使用。

use std::any::TypeId;
use std::marker::PhantomData;

/// Latest 交付策略：通道保存最近一个值，中间值可合并；新观察可获得当前
/// 缓冲值，但通道不是跨空闲期的业务缓存。
#[derive(Debug)]
pub struct Latest;

/// Broadcast 交付策略：有界逐条交付，按同一通道发送顺序；慢消费者得到
/// 显式 [`Lagged`](crate::RecvError::Lagged)。
#[derive(Debug)]
pub struct Broadcast;

/// Signal 交付策略：只传递可合并的变化唤醒，消息固定为 `()`。
#[derive(Debug)]
pub struct Signal;

// Identity includes the exact types, so neither a family nor its keys may
// be coerced to a different type (e.g. via function pointer variance).
type Invariant<K, T, P> = PhantomData<fn(K, T, P) -> (K, T, P)>;

/// 一个 `channel_family!` 声明的静态描述。
///
/// `ChannelFamily` 不含通道状态，可自由 [`Copy`]；`K`/`T` 不因此获得额外
/// 约束。全局通道用 `at(())` 选择，没有独立的 scope 概念。
pub struct ChannelFamily<K, T, P> {
    identity: fn() -> TypeId,
    capacity: usize,
    _marker: Invariant<K, T, P>,
}

impl<K, T, P> ChannelFamily<K, T, P> {
    const fn from_types<M: 'static, const CAPACITY: usize>() -> Self
    where
        K: 'static,
        T: 'static,
        P: 'static,
    {
        Self {
            identity: TypeId::of::<(M, K, T, P, [(); CAPACITY])>,
            capacity: CAPACITY,
            _marker: PhantomData,
        }
    }
}

// 静态描述只由函数指针和整数组成：按值复制，不给 K/T/P 附加约束。
impl<K, T, P> Copy for ChannelFamily<K, T, P> {}

impl<K, T, P> Clone for ChannelFamily<K, T, P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K, T> ChannelFamily<K, T, Latest> {
    /// Macro helper; the marker and types determine identity.
    #[doc(hidden)]
    pub const fn from_marker<M: 'static>() -> Self
    where
        K: 'static,
        T: 'static,
    {
        Self::from_types::<M, 0>()
    }

    /// 针对一个键构造通道键。不分配、不查表、不创建通道。
    pub fn at(&self, key: K) -> ChannelKey<K, T, Latest> {
        ChannelKey::new(self.identity, 0, key)
    }
}

impl<K, T> ChannelFamily<K, T, Broadcast> {
    /// Macro helper; identity includes the validated capacity.
    #[doc(hidden)]
    pub const fn from_marker<M: 'static, const CAPACITY: usize>() -> Self
    where
        K: 'static,
        T: 'static,
    {
        assert!(
            CAPACITY.is_power_of_two() && CAPACITY <= usize::MAX / 2,
            "broadcast capacity must be a positive power of two no greater than usize::MAX / 2"
        );
        Self::from_types::<M, CAPACITY>()
    }

    /// 针对一个键构造通道键。不分配、不查表、不创建通道。
    pub fn at(&self, key: K) -> ChannelKey<K, T, Broadcast> {
        ChannelKey::new(self.identity, self.capacity, key)
    }
}

impl<K> ChannelFamily<K, (), Signal> {
    /// Macro helper; a Signal carries no message.
    #[doc(hidden)]
    pub const fn from_marker<M: 'static>() -> Self
    where
        K: 'static,
    {
        Self::from_types::<M, 0>()
    }

    /// 针对一个键构造通道键。不分配、不查表、不创建通道。
    pub fn at(&self, key: K) -> ChannelKey<K, (), Signal> {
        ChannelKey::new(self.identity, 0, key)
    }
}

/// 一个具体通道的键：家族身份加一个 `K`。
///
/// 相同家族与相同 `K` 才是同一通道；相同 `K`/`T` 的不同家族完全隔离。
/// 键按需 [`Clone`]。
pub struct ChannelKey<K, T, P> {
    identity: fn() -> TypeId,
    capacity: usize,
    key: K,
    _marker: Invariant<K, T, P>,
}

impl<K, T, P> ChannelKey<K, T, P> {
    fn new(identity: fn() -> TypeId, capacity: usize, key: K) -> Self {
        Self {
            identity,
            capacity,
            key,
            _marker: PhantomData,
        }
    }

    pub(crate) fn identity(&self) -> TypeId {
        (self.identity)()
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn key(&self) -> &K {
        &self.key
    }

    pub(crate) fn into_key(self) -> K {
        self.key
    }
}

impl<K: Clone, T, P> Clone for ChannelKey<K, T, P> {
    fn clone(&self) -> Self {
        Self::new(self.identity, self.capacity, self.key.clone())
    }
}

impl<K: std::fmt::Debug, T, P> std::fmt::Debug for ChannelKey<K, T, P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 家族身份是内部机械：不进入展示，也不进入相等性。
        f.debug_struct("ChannelKey")
            .field("key", &self.key)
            .finish()
    }
}

/// 声明一个通道家族。
///
/// 生成一个静态 [`ChannelFamily`]：身份是声明内部私有的 marker 类型，容量在
/// 声明期固定。三种形式：
///
/// ```ignore
/// channel_family!(pub LIVE_SAMPLE: AgentKey => TransientSample, Latest);
/// channel_family!(pub SAMPLE_EVENTS: AgentKey => TransientSample, Broadcast(128));
/// channel_family!(pub LOCAL_WAKE: () => (), Signal);
/// ```
///
/// Broadcast 容量必须是非零的 2 的幂，且不超过 Tokio 的上限
/// （`usize::MAX / 2`），声明时校验。Signal 的消息类型固定为 `()`。
/// 宏调用公开的构造辅助函数，外部可以用自己的 marker 声明家族，但不能
/// 传入任意 identity；同一个 marker 改变类型、策略或容量会产生不同身份。
///
/// ```compile_fail,E0080
/// pl_bus::channel_family!(INVALID: () => u64, Broadcast(3));
/// ```
#[macro_export]
macro_rules! channel_family {
    ($( #[$meta:meta] )* $vis:vis $name:ident : $key:ty => $msg:ty, Latest) => {
        $crate::channel_family!(@declare $( #[$meta] )* $vis $name: $key => $msg, $crate::Latest);
    };
    ($( #[$meta:meta] )* $vis:vis $name:ident : $key:ty => $msg:ty, Broadcast($capacity:expr)) => {
        $crate::channel_family!(@declare $( #[$meta] )* $vis $name: $key => $msg, $crate::Broadcast, $capacity);
    };
    ($( #[$meta:meta] )* $vis:vis $name:ident : $key:ty => (), Signal) => {
        $crate::channel_family!(@declare $( #[$meta] )* $vis $name: $key => (), $crate::Signal);
    };
    ($( #[$meta:meta] )* $vis:vis $name:ident : $key:ty => $msg:ty, Signal) => {
        compile_error!("signal families must declare `()` as the message type");
    };
    (@declare $( #[$meta:meta] )* $vis:vis $name:ident : $key:ty => $msg:ty, $policy:ty $(, $capacity:expr)?) => {
        $( #[$meta] )*
        $vis static $name: $crate::ChannelFamily<$key, $msg, $policy> = {
            struct Marker;
            $crate::ChannelFamily::<$key, $msg, $policy>::from_marker::<Marker $(, { $capacity })?>()
        };
    };
}
