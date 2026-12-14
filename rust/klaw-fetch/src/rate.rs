use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// Strict global token-pacing rate limiter shared across all async workers.
/// Ensures outbound HTTP requests never exceed `rps` requests per second.
pub struct RateLimiter {
    interval: Duration,
    next_slot: Mutex<Instant>,
}

impl RateLimiter {
    pub fn new(rps: f64) -> Self {
        let clamped = rps.clamp(1.0, 20.0);
        Self {
            interval: Duration::from_secs_f64(1.0 / clamped),
            next_slot: Mutex::new(Instant::now()),
        }
    }

    #[cfg(test)]
    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub async fn acquire(&self) {
        let wait = {
            let mut next = self.next_slot.lock().await;
            let now = Instant::now();
            if now < *next {
                let w = *next - now;
                *next += self.interval;
                w
            } else {
                *next = now + self.interval;
                Duration::ZERO
            }
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn paces_requests_globally() {
        let limiter = RateLimiter::new(20.0); // 50ms interval
        let start = Instant::now();
        for _ in 0..4 {
            limiter.acquire().await;
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed >= Duration::from_millis(135),
            "expected >= 135ms for 4 slots at 20 rps, got {:?}",
            elapsed
        );
    }

    #[test]
    fn clamps_rps() {
        let low = RateLimiter::new(0.1);
        assert_eq!(low.interval(), Duration::from_secs(1));
        let high = RateLimiter::new(100.0);
        assert_eq!(high.interval(), Duration::from_millis(50));
    }
}
