-- Subscription status of each Claude account, as reported by the Mac mini publisher (raw billing status:
-- 'active', 'canceled', 'past_due', 'trialing', ...). 'unknown' = not measured: it never means "stopped".
ALTER TABLE accounts ADD COLUMN subscription_status TEXT NOT NULL DEFAULT 'unknown';
