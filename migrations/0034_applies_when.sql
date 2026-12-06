-- 0.1.17: when a memory applies. NULL is unrestricted. Unqualified names follow
-- 0001: the runner sets search_path to the tenant schema, then public.
ALTER TABLE memories ADD COLUMN applies_when jsonb;

-- Shipped here because applied migrations are never edited. A1.2 is the first caller.
CREATE FUNCTION cairn_applies_when(s jsonb, p text, c text, a text) RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
  SELECT s IS NULL OR (
    (NOT (s ? 'paths') OR EXISTS (SELECT 1 FROM jsonb_array_elements_text(s->'paths') x
       WHERE CASE WHEN right(x,1)='/' THEN starts_with(p,x) ELSE p=x END))
    AND (NOT (s ? 'commands') OR EXISTS (SELECT 1 FROM jsonb_array_elements_text(s->'commands') x
       WHERE c=x OR starts_with(c, x||' ')))
    AND (NOT (s ? 'agents') OR EXISTS (SELECT 1 FROM jsonb_array_elements_text(s->'agents') x WHERE a=x)))
$$;
