-- Seed data: default memory categories, tags, and starter financial accounts.

INSERT INTO memory_categories (name, name_dari, slug) VALUES
    ('General', 'عمومی', 'general'),
    ('Work', 'کار', 'work'),
    ('Personal', 'شخصی', 'personal'),
    ('Finance', 'مالی', 'finance'),
    ('Decisions', 'تصمیمات', 'decisions'),
    ('Projects', 'پروژه‌ها', 'projects'),
    ('People', 'افراد', 'people')
ON CONFLICT (slug) DO NOTHING;

INSERT INTO memory_tags (name, slug, color) VALUES
    ('important', 'important', '#e74c3c'),
    ('follow-up', 'follow-up', '#f39c12'),
    ('reference', 'reference', '#3498db')
ON CONFLICT (slug) DO NOTHING;

-- Starter financial accounts (cash + main bank in AFN).
INSERT INTO financial_accounts (name, name_dari, account_type, currency) VALUES
    ('Main Cash', 'نقد اصلی', 'cash', 'AFN'),
    ('Main Bank', 'بانک اصلی', 'bank', 'AFN')
ON CONFLICT DO NOTHING;
