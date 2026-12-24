//! getScreenShare: despertador do driver. O relógio do tokio arredonda para o
//! milissegundo seguinte, e as rajadas que medem a banda são de 2 ms: com esse
//! atraso a estimativa saía pela metade. No Linux usa um timerfd.

use std::time::Instant;

#[cfg(not(target_os = "linux"))]
pub(super) struct Alarm;

#[cfg(not(target_os = "linux"))]
impl Alarm {
    pub(super) fn new() -> Self {
        Self
    }
    pub(super) async fn until(&self, at: Instant) {
        tokio::time::sleep_until(at.into()).await;
    }
}

#[cfg(target_os = "linux")]
pub(super) use linux::Alarm;

#[cfg(target_os = "linux")]
mod linux {
    use super::Instant;
    use rustix::time::{
        timerfd_create, timerfd_settime, Itimerspec, TimerfdClockId, TimerfdFlags,
        TimerfdTimerFlags, Timespec,
    };
    use std::os::fd::OwnedFd;
    use tokio::io::{unix::AsyncFd, Interest};

    /// Sem timerfd (limite de arquivos abertos), volta ao relógio do tokio.
    pub(in super::super) struct Alarm(Option<AsyncFd<OwnedFd>>);

    impl Alarm {
        /// Precisa estar dentro de um runtime do tokio.
        pub(in super::super) fn new() -> Self {
            let flags = TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC;
            let timer = timerfd_create(TimerfdClockId::Monotonic, flags).ok();
            // SAFETY: o AsyncFd é o dono do descritor, que só fecha junto com ele.
            Self(timer.and_then(|fd| {
                unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }.ok()
            }))
        }

        /// Pode ser cancelado e chamado de novo com outro horário.
        pub(in super::super) async fn until(&self, at: Instant) {
            let wait = at.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                // Deixa as outras tarefas da thread andarem.
                return tokio::task::yield_now().await;
            }
            let zero = Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            let spec = Itimerspec {
                it_interval: zero,
                it_value: Timespec {
                    tv_sec: wait.as_secs().min(i32::MAX as u64) as _,
                    tv_nsec: wait.subsec_nanos() as _,
                },
            };
            let armed = self
                .0
                .as_ref()
                .filter(|fd| timerfd_settime(fd, TimerfdTimerFlags::empty(), &spec).is_ok());
            let Some(fd) = armed else {
                return tokio::time::sleep_until(at.into()).await;
            };
            // Armar de novo zera o disparo anterior; a leitura confirma este.
            while let Ok(mut ready) = fd.readable().await {
                let read = ready
                    .try_io(|fd| rustix::io::read(fd, &mut [0u8; 8]).map_err(std::io::Error::from));
                if read.is_ok() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Alarm;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn wakes_on_time_and_can_be_rearmed() {
        let alarm = Alarm::new();
        // Um horário distante cancelado não atrapalha o seguinte.
        let far = Instant::now() + Duration::from_secs(60);
        let cancelled = tokio::time::timeout(Duration::from_millis(5), alarm.until(far)).await;
        assert!(cancelled.is_err());
        for _ in 0..20 {
            let at = Instant::now() + Duration::from_micros(300);
            alarm.until(at).await;
            assert!(Instant::now() >= at);
        }
        alarm.until(Instant::now()).await;
    }
}
