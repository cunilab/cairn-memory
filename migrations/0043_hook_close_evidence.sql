ALTER TABLE hook_receipts ADD COLUMN callback_chain text;
ALTER TABLE hook_brief_stages ADD COLUMN transferred_device_id text REFERENCES devices;
