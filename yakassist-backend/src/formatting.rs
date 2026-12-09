//! Localized formatting for expense answers.
//!
//! Every number here comes from `FinanceService`; this module only formats.

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use yakassist_core::{Currency, Language};
use yakassist_finance::models::{
    CategoryExpense, ExpenseRecord, ExpenseSummary, ExpenseTotal, InventoryItem,
    InventorySalesReport, InventorySummary, MovementAggregate, MovementTotal,
};

use crate::dates::{self, DateRange, DateRangeSpec};

pub fn format_expense_list(
    records: &[ExpenseRecord],
    summary: &ExpenseSummary,
    spec: &DateRangeSpec,
    range: DateRange,
    today: NaiveDate,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let label = dates::range_label(spec, today, lang);
    let mut out = String::new();
    out.push_str(&title(spec, &label, lang));
    out.push('\n');

    if let Some(from) = range.from {
        if !range.is_all() {
            out.push_str(&format!("📅 {}\n", format_date(from, lang)));
        }
    }
    out.push('\n');

    if records.is_empty() {
        let message = if en {
            format!("No expenses were recorded for {label}.")
        } else {
            format!("هیچ مصرفی برای {label} ثبت نشده است.")
        };
        out.push_str(&message);
        return out;
    }

    for (index, record) in records.iter().enumerate() {
        let number = if en {
            (index + 1).to_string()
        } else {
            to_persian_digits(&(index + 1).to_string())
        };
        let description = record
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or(if en { "Expense" } else { "مصرف" });
        let mut line = format!("{number}. {description}");
        if let Some(contact) = record.contact_name.as_deref() {
            if !contact.trim().is_empty() {
                line.push_str(if en { " — to " } else { " — به " });
                line.push_str(contact);
            }
        }
        line.push_str(" — ");
        line.push_str(&money(record.amount, &record.currency, lang));
        out.push_str(&line);
        out.push('\n');
    }

    out.push_str("\n━━━━━━━━━━━━━━━━\n");
    out.push_str(&format!(
        "{}: {}\n",
        if en {
            "Transactions"
        } else {
            "تعداد معاملات"
        },
        count(summary.count, lang)
    ));
    out.push_str(&totals_line(&summary.by_currency, lang));

    if summary.count as usize > records.len() {
        out.push_str(&format!(
            "\n{} {} / {}\n",
            if en { "Showing" } else { "نمایش" },
            count(records.len() as i64, lang),
            count(summary.count, lang)
        ));
    }
    out
}

pub fn format_expense_summary(
    summary: &ExpenseSummary,
    spec: &DateRangeSpec,
    range: DateRange,
    today: NaiveDate,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let label = dates::range_label(spec, today, lang);
    let mut out = String::new();
    out.push_str(&summary_title(&label, lang));
    out.push('\n');
    if let Some(from) = range.from {
        if !range.is_all() {
            out.push_str(&format!("📅 {}\n", format_date(from, lang)));
        }
    }
    out.push('\n');

    if summary.count == 0 {
        let message = if en {
            format!("No expenses were recorded for {label}.")
        } else {
            format!("هیچ مصرفی برای {label} ثبت نشده است.")
        };
        out.push_str(&message);
        return out;
    }

    out.push_str(&totals_line(&summary.by_currency, lang));
    out.push_str(&format!(
        "{}: {}\n",
        if en {
            "Transactions"
        } else {
            "تعداد معاملات"
        },
        count(summary.count, lang)
    ));

    if !summary.by_category.is_empty() {
        out.push_str(&format!(
            "\n{}\n",
            if en {
                "By category:"
            } else {
                "تفکیک بر اساس دسته:"
            }
        ));
        for category in summary.by_category.iter().take(10) {
            out.push_str(&format!(
                "• {} — {} ({} {})\n",
                category_label(category, en),
                money(category.total, &category.currency, lang),
                count(category.count as i64, lang),
                if en { "txn" } else { "معامله" }
            ));
        }
    }

    out
}

pub fn format_income_summary(
    summary: &ExpenseSummary,
    spec: &DateRangeSpec,
    range: DateRange,
    today: NaiveDate,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let label = dates::range_label(spec, today, lang);
    let mut out = format!("{} — {}\n", if en { "Income Summary" } else { "خلاصه عواید" }, label);
    if let Some(from) = range.from {
        if !range.is_all() {
            out.push_str(&format!("📅 {}\n", format_date(from, lang)));
        }
    }
    if summary.by_currency.is_empty() {
        out.push_str(&format!("{}: {}\n", if en { "Total income" } else { "مجموع عواید" }, money(Decimal::ZERO, &Currency::AFN, lang)));
    } else {
        for total in &summary.by_currency {
            out.push_str(&format!("{}: {}\n", if en { "Total income" } else { "مجموع عواید" }, money(total.total, &total.currency, lang)));
        }
    }
    out.push_str(&format!("{}: {}\n", if en { "Transactions" } else { "تعداد معاملات" }, count(summary.count, lang)));
    out
}

/// Format the transaction details shown for a draft before confirmation.
pub fn format_transaction_draft_confirmation(
    amount: Decimal,
    currency: &Currency,
    transaction_type: &str,
    description: Option<&str>,
    paid_to: Option<&str>,
    paid_by: Option<&str>,
    project: Option<&str>,
    date: NaiveDate,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let kind = if transaction_type.eq_ignore_ascii_case("income") {
        if en { "Income" } else { "عواید" }
    } else if en {
        "Expense"
    } else {
        "مصارف"
    };
    let mut lines = vec![
        format!("{}: {kind}", if en { "Type" } else { "نوع معامله" }),
        format!(
            "{}: {}",
            if en { "Amount" } else { "مبلغ" },
            money(amount, currency, lang)
        ),
        format!(
            "{}: {}",
            if en { "Date" } else { "تاریخ" },
            format_date(date, lang)
        ),
    ];
    for (label, value) in [
        (if en { "Purpose" } else { "هدف" }, description),
        (if en { "Paid to" } else { "پرداخت به" }, paid_to),
        (if en { "Paid by" } else { "پرداخت کننده" }, paid_by),
        (if en { "Project" } else { "پروژه" }, project),
    ] {
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            lines.push(format!("{label}: {}", value.trim()));
        }
    }
    lines.join("\n")
}

pub fn format_combined_summary(
    income: &ExpenseSummary,
    expenses: &ExpenseSummary,
    spec: &DateRangeSpec,
    range: DateRange,
    today: NaiveDate,
    lang: Language,
) -> String {
    use std::collections::{BTreeMap, BTreeSet};
    let en = matches!(lang, Language::English);
    let label = dates::range_label(spec, today, lang);
    let mut income_by_currency = BTreeMap::new();
    let mut expense_by_currency = BTreeMap::new();
    for total in &income.by_currency {
        income_by_currency.insert(total.currency.to_string(), (total.currency.clone(), total.total));
    }
    for total in &expenses.by_currency {
        expense_by_currency.insert(total.currency.to_string(), total.total);
    }
    let currencies: BTreeSet<String> = income_by_currency.keys().chain(expense_by_currency.keys()).cloned().collect();
    let mut out = format!("{} — {}\n", if en { "Income and Expense Summary" } else { "خلاصه عواید و مصارف" }, label);
    if let Some(from) = range.from {
        if !range.is_all() {
            out.push_str(&format!("📅 {}\n", format_date(from, lang)));
        }
    }
    for code in currencies {
        let (currency, income_total) = income_by_currency.get(&code).cloned().unwrap_or((Currency::AFN, Decimal::ZERO));
        let expense_total = expense_by_currency.get(&code).copied().unwrap_or(Decimal::ZERO);
        out.push_str(&format!(
            "{}: {}\n{}: {}\n{}: {}\n",
            if en { "Total income" } else { "مجموع عواید" }, money(income_total, &currency, lang),
            if en { "Total expenses" } else { "مجموع مصارف" }, money(expense_total, &currency, lang),
            if en { "Net balance" } else { "بیلانس خالص" }, money(income_total - expense_total, &currency, lang)
        ));
    }
    if income.by_currency.is_empty() && expenses.by_currency.is_empty() {
        let zero = money(Decimal::ZERO, &Currency::AFN, lang);
        out.push_str(&format!("{}: {zero}\n{}: {zero}\n{}: {zero}\n",
            if en { "Total income" } else { "مجموع عواید" },
            if en { "Total expenses" } else { "مجموع مصارف" },
            if en { "Net balance" } else { "بیلانس خالص" }));
    }
    out
}

fn title(spec: &DateRangeSpec, label: &str, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    match spec {
        DateRangeSpec::Today => {
            if en {
                "📋 Today's Expenses".into()
            } else {
                "📋 مصارف امروز".into()
            }
        }
        DateRangeSpec::Yesterday => {
            if en {
                "📋 Yesterday's Expenses".into()
            } else {
                "📋 مصارف دیروز".into()
            }
        }
        DateRangeSpec::ThisMonth => {
            if en {
                "📋 This Month's Expenses".into()
            } else {
                "📋 مصارف این ماه".into()
            }
        }
        DateRangeSpec::LastMonth => {
            if en {
                "📋 Last Month's Expenses".into()
            } else {
                "📋 مصارف ماه گذشته".into()
            }
        }
        DateRangeSpec::All => {
            if en {
                "📋 All Expenses".into()
            } else {
                "📋 تمام مصارف".into()
            }
        }
        _ => format!("📋 {} — {label}", if en { "Expenses" } else { "مصارف" }),
    }
}

fn summary_title(label: &str, lang: Language) -> String {
    if matches!(lang, Language::English) {
        format!("📊 Expense Summary — {label}")
    } else {
        format!("📊 خلاصه مصارف — {label}")
    }
}

fn totals_line(totals: &[yakassist_finance::models::ExpenseTotal], lang: Language) -> String {
    let en = matches!(lang, Language::English);
    if totals.is_empty() {
        return format!(
            "{}: {}\n",
            if en { "Total" } else { "مجموع" },
            money(Decimal::ZERO, &Currency::AFN, lang)
        );
    }
    let mut out = String::new();
    for total in totals {
        out.push_str(&format!(
            "{}: {}\n",
            if en { "Total" } else { "مجموع" },
            money(total.total, &total.currency, lang)
        ));
    }
    out
}

fn category_label(category: &CategoryExpense, en: bool) -> String {
    let value = category.category.trim();
    if value.is_empty() {
        if en {
            "Other".to_string()
        } else {
            "سایر".to_string()
        }
    } else {
        value.to_string()
    }
}

pub fn money(amount: Decimal, currency: &Currency, lang: Language) -> String {
    let number = decimal(amount, lang);
    let code = currency_label(currency, lang);
    if matches!(lang, Language::English) {
        format!("{code} {number}")
    } else {
        format!("{number} {code}")
    }
}

pub fn currency_label(currency: &Currency, lang: Language) -> String {
    if matches!(lang, Language::English) {
        currency.to_string()
    } else {
        match currency {
            Currency::AFN => "افغانی".to_string(),
            Currency::USD => "دالر".to_string(),
            Currency::EUR => "یورو".to_string(),
            Currency::GBP => "پوند".to_string(),
            Currency::TRY => "لیر".to_string(),
            Currency::Other(s) => s.clone(),
        }
    }
}

pub fn decimal(value: Decimal, lang: Language) -> String {
    let rounded = value.round_dp(2).normalize();
    let mut text = rounded.to_string();
    let negative = text.starts_with('-');
    if negative {
        text.remove(0);
    }
    let (integer, fraction) = match text.split_once('.') {
        Some((i, f)) => (i.to_string(), Some(f.trim_end_matches('0').to_string())),
        None => (text, None),
    };
    let grouped = group_thousands(&integer, matches!(lang, Language::Dari));
    let mut result = grouped;
    if let Some(fraction) = fraction.filter(|f| !f.is_empty()) {
        result.push('.');
        result.push_str(&fraction);
    }
    if negative {
        result.insert(0, '-');
    }
    if matches!(lang, Language::Dari) {
        to_persian_digits(&result)
    } else {
        result
    }
}

pub fn count(value: i64, lang: Language) -> String {
    if matches!(lang, Language::Dari) {
        to_persian_digits(&value.to_string())
    } else {
        value.to_string()
    }
}

pub fn format_date(date: NaiveDate, lang: Language) -> String {
    if matches!(lang, Language::English) {
        format!(
            "{} {}, {}",
            month_name_en(date.month()),
            date.day(),
            date.year()
        )
    } else {
        format!(
            "{} {} {}",
            to_persian_digits(&date.day().to_string()),
            month_name_fa(date.month()),
            to_persian_digits(&date.year().to_string())
        )
    }
}

fn month_name_en(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "",
    }
}

fn month_name_fa(month: u32) -> &'static str {
    match month {
        1 => "جنوری",
        2 => "فبروری",
        3 => "مارچ",
        4 => "اپریل",
        5 => "می",
        6 => "جون",
        7 => "جولای",
        8 => "اگست",
        9 => "سپتمبر",
        10 => "اکتوبر",
        11 => "نوامبر",
        12 => "دسمبر",
        _ => "",
    }
}

fn group_thousands(value: &str, persian_separator: bool) -> String {
    let separator = if persian_separator { '٬' } else { ',' };
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    for (index, c) in chars.iter().enumerate() {
        if index > 0 && (chars.len() - index) % 3 == 0 {
            out.push(separator);
        }
        out.push(*c);
    }
    out
}

pub fn to_persian_digits(value: &str) -> String {
    value
        .chars()
        .map(|c| match c {
            '0'..='9' => char::from_u32(c as u32 - '0' as u32 + 0x06F0).unwrap_or(c),
            _ => c,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Inventory formatting
// ---------------------------------------------------------------------------

pub fn format_inventory_list(
    items: &[InventoryItem],
    summary: &InventorySummary,
    low_stock_only: bool,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let mut out = String::new();

    out.push_str(if low_stock_only {
        if en {
            "⚠️ Low Stock Items"
        } else {
            "⚠️ موجودی کم"
        }
    } else if en {
        "📦 Inventory"
    } else {
        "📦 موجودی انبار"
    });
    out.push('\n');
    out.push_str(&format!(
        "{}: {}\n\n",
        if en { "Items" } else { "اقلام" },
        count(summary.item_count, lang)
    ));

    if items.is_empty() {
        out.push_str(if en {
            if low_stock_only {
                "No items match the low-stock filter. Low-stock depends on each item's own minimum level (set when registering stock); nothing has been configured below its threshold yet. Set a per-item minimum level and then \"low stock items\" will show items at or below it."
            } else {
                "No inventory items are recorded."
            }
        } else {
            if low_stock_only {
                "هیچ قلمی با فیلتر موجودی کم پیدا نشد. موجودی کم به حداقل تعیین‌شده برای هر قلم بستگی دارد؛ هنوز قلمی که به زیر آستانهٔ خود رسیده باشد وجود ندارد. سطح حداقل هر قلم را هنگام ثبت مشخص کنید تا در این لیست نمایش داده شود."
            } else {
                "هیچ قلمی در انبار ثبت نشده است."
            }
        });
        return out;
    }

    for (index, item) in items.iter().enumerate() {
        let number = if en {
            (index + 1).to_string()
        } else {
            to_persian_digits(&(index + 1).to_string())
        };
        let name = item
            .name_dari
            .as_deref()
            .filter(|n| !n.trim().is_empty() && !en)
            .unwrap_or(&item.name);

        let low = item.current_stock <= item.min_stock_level;
        let marker = if low { "⚠️ " } else { "" };

        out.push_str(&format!(
            "{marker}{number}. {name} — {} {}",
            decimal(item.current_stock, lang),
            unit_label_qty(&item.unit, item.current_stock, lang)
        ));
        if item.min_stock_level > Decimal::ZERO {
            out.push_str(&format!(
                " ({} {} {})",
                if en { "min" } else { "حداقل" },
                decimal(item.min_stock_level, lang),
                unit_label_qty(&item.unit, item.min_stock_level, lang)
            ));
        }
        if let Some(cost) = item.unit_cost {
            out.push_str(" · ");
            out.push_str(&money(cost, &item.currency, lang));
            if en {
                out.push_str("/unit");
            } else {
                out.push_str(" فی واحد");
            }
        }
        if let Some(price) = item.selling_price {
            out.push_str(" · ");
            out.push_str(if en { "sells " } else { "فروش " });
            out.push_str(&money(price, &item.currency, lang));
        }
        out.push('\n');
    }

    if !summary.value_by_currency.is_empty() {
        out.push_str("\n━━━━━━━━━━━━━━━━\n");
        for total in &summary.value_by_currency {
            out.push_str(&format!(
                "{}: {}\n",
                if en {
                    "Stock value"
                } else {
                    "ارزش موجودی"
                },
                money(total.total, &total.currency, lang)
            ));
        }
    }
    if summary.low_stock_count > 0 {
        out.push_str(&format!(
            "{}: {}\n",
            if en { "Low stock" } else { "موجودی کم" },
            count(summary.low_stock_count, lang)
        ));
    }

    out
}

pub fn format_inventory_summary(summary: &InventorySummary, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let mut out = String::new();
    out.push_str(if en {
        "📦 Inventory Summary"
    } else {
        "📦 خلاصه موجودی انبار"
    });
    out.push_str("\n\n");
    out.push_str(&format!(
        "{}: {}\n",
        if en { "Items" } else { "اقلام" },
        count(summary.item_count, lang)
    ));
    out.push_str(&format!(
        "{}: {}\n",
        if en { "Low stock" } else { "موجودی کم" },
        count(summary.low_stock_count, lang)
    ));
    if summary.value_by_currency.is_empty() {
        out.push_str(&format!(
            "{}: {}\n",
            if en {
                "Stock value"
            } else {
                "ارزش موجودی"
            },
            money(Decimal::ZERO, &Currency::AFN, lang)
        ));
    } else {
        for total in &summary.value_by_currency {
            out.push_str(&format!(
                "{}: {}\n",
                if en {
                    "Stock value"
                } else {
                    "ارزش موجودی"
                },
                money(total.total, &total.currency, lang)
            ));
        }
    }
    out
}

pub fn format_inventory_added(item: &InventoryItem, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let name = item
        .name_dari
        .as_deref()
        .filter(|s| !s.trim().is_empty() && !en)
        .unwrap_or(&item.name);
    let mut out = String::new();
    out.push_str(if en {
        "✅ Item saved to inventory"
    } else {
        "✅ قلم در انبار ذخیره شد"
    });
    out.push_str("\n\n");
    out.push_str(&format!("{}: {}\n", if en { "Name" } else { "نام" }, name));
    out.push_str(&format!(
        "{}: {} {}\n",
        if en { "Quantity" } else { "مقدار" },
        decimal(item.current_stock, lang),
        unit_label_qty(&item.unit, item.current_stock, lang)
    ));
    if item.min_stock_level > Decimal::ZERO {
        out.push_str(&format!(
            "{}: {} {}\n",
            if en { "Minimum" } else { "حداقل" },
            decimal(item.min_stock_level, lang),
            unit_label_qty(&item.unit, item.min_stock_level, lang)
        ));
    }
    if let Some(cost) = item.unit_cost {
        out.push_str(&format!(
            "{}: {}\n",
            if en { "Unit cost" } else { "قیمت واحد" },
            money(cost, &item.currency, lang)
        ));
    }
    if let Some(price) = item.selling_price {
        out.push_str(&format!(
            "{}: {}\n",
            if en {
                "Selling price"
            } else {
                "قیمت فروش"
            },
            money(price, &item.currency, lang)
        ));
    }
    out
}

/// Format a sales report. `metric` selects the emphasis: `quantity`,
/// `revenue`, `by_item`, or `summary` (the default).
pub fn format_inventory_sales_report(
    report: &InventorySalesReport,
    metric: &str,
    spec: &DateRangeSpec,
    today: NaiveDate,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let label = dates::range_label(spec, today, lang);
    let mut out = String::new();
    out.push_str(if en {
        "🧾 Sales Report"
    } else {
        "🧾 گزارش فروش"
    });
    out.push('\n');
    out.push_str(&format!("📅 {}\n", label));

    if report.by_item.is_empty() {
        out.push_str(if en {
            "\nNo sales are recorded for this period."
        } else {
            "\nدر این دوره فروشی ثبت نشده است."
        });
        return out;
    }

    out.push('\n');
    for line in &report.by_item {
        let name = line.name.trim();
        let qty = format!(
            "{} {}",
            decimal(line.quantity, lang),
            unit_label_qty(&line.unit, line.quantity, lang)
        );
        let revenue = money(line.revenue, &line.currency, lang);
        match metric {
            "quantity" => {
                out.push_str(&format!("• {name} — {qty}\n"));
            }
            "revenue" => {
                out.push_str(&format!("• {name} — {revenue}\n"));
            }
            _ => {
                out.push_str(&format!("• {name} — {qty} · {revenue}\n"));
            }
        }
    }

    if metric != "quantity" && !report.revenue_by_currency.is_empty() {
        out.push_str("\n━━━━━━━━━━━━━━━━\n");
        for total in &report.revenue_by_currency {
            out.push_str(&format!(
                "{}: {}\n",
                if en { "Total revenue" } else { "مجموع فروش" },
                money(total.total, &total.currency, lang)
            ));
        }
    }
    out
}

/// Format a stock-movement report (issued, sold, purchased, adjusted).
pub fn format_inventory_movement_report(
    totals: &[MovementTotal],
    movement_type: &str,
    item_name: Option<&str>,
    spec: &DateRangeSpec,
    today: NaiveDate,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let label = dates::range_label(spec, today, lang);
    let title = match movement_type {
        "issue" => {
            if en {
                "📤 Issued Stock"
            } else {
                "📤 اجناس اخراج‌شده"
            }
        }
        "sale" => {
            if en {
                "🧾 Sold Stock"
            } else {
                "🧾 اجناس فروخته‌شده"
            }
        }
        "purchase" => {
            if en {
                "📥 Purchased Stock"
            } else {
                "📥 اجناس خریداری‌شده"
            }
        }
        _ => {
            if en {
                "🔄 Stock Movements"
            } else {
                "🔄 حرکات انبار"
            }
        }
    };

    let mut out = String::new();
    out.push_str(title);
    out.push('\n');
    if let Some(name) = item_name.filter(|n| !n.trim().is_empty()) {
        out.push_str(&format!(
            "{}: {}\n",
            if en { "Item" } else { "قلم" },
            name
        ));
    }
    out.push_str(&format!("📅 {}\n", label));

    if totals.is_empty() {
        out.push_str(if en {
            "\nNo movements are recorded for this period."
        } else {
            "\nدر این دوره حرکتی ثبت نشده است."
        });
        return out;
    }

    out.push('\n');
    for line in totals {
        let name = line.name.trim();
        out.push_str(&format!(
            "• {name} — {} {}\n",
            decimal(line.quantity, lang),
            unit_label_qty(&line.unit, line.quantity, lang)
        ));
    }
    out
}

/// Format the aggregated movement report. Movements are grouped by kind so
/// receipts, issues, sales and adjustments stay distinguishable. Quantities are
/// reported per item/unit (never summed across different units) and each line
/// shows the transaction count separately from the quantity moved.
pub fn format_inventory_movements(
    lines: &[MovementAggregate],
    item_name: Option<&str>,
    spec: &DateRangeSpec,
    today: NaiveDate,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let label = dates::range_label(spec, today, lang);
    let mut out = String::new();
    out.push_str(if en { "🔄 Stock Movements" } else { "🔄 حرکات انبار" });
    out.push('\n');
    if let Some(name) = item_name.filter(|n| !n.trim().is_empty()) {
        out.push_str(&format!("{}: {}\n", if en { "Item" } else { "قلم" }, name));
    }
    out.push_str(&format!("📅 {}\n", label));

    if lines.is_empty() {
        out.push_str(if en {
            "\nNo movements are recorded for this period."
        } else {
            "\nدر این دوره حرکتی ثبت نشده است."
        });
        return out;
    }

    // Group by movement kind, in a stable, human-meaningful order.
    let groups: [(&str, &str, &str); 4] = [
        ("in", "📥 Received", "📥 وارده"),
        ("issue", "📤 Issued", "📤 اخراج‌شده"),
        ("sale", "🧾 Sold", "🧾 فروخته‌شده"),
        ("adjustment", "🔧 Adjusted", "🔧 تعدیل‌شده"),
    ];
    let mut total_count: i64 = 0;
    for (kind, en_title, fa_title) in groups {
        let group: Vec<&MovementAggregate> = lines
            .iter()
            .filter(|l| movement_kind(&l.movement_type) == kind)
            .collect();
        if group.is_empty() {
            continue;
        }
        out.push('\n');
        out.push_str(if en { en_title } else { fa_title });
        out.push('\n');
        for line in group {
            total_count += line.transaction_count;
            let name = line.name.trim();
            let qty = format!(
                "{} {}",
                decimal(line.quantity, lang),
                unit_label_qty(&line.unit, line.quantity, lang)
            );
            let count = if en {
                format!(
                    "{} transaction{}",
                    line.transaction_count,
                    if line.transaction_count == 1 { "" } else { "s" }
                )
            } else {
                format!("{} تراکنش", line.transaction_count)
            };
            out.push_str(&format!("• {name} — {qty} ({count})\n"));
        }
    }
    out.push('\n');
    out.push_str(&if en {
        format!("Total: {total_count} movement(s)")
    } else {
        format!("مجموع: {} حرکت", total_count)
    });
    out
}

/// Map a raw movement type to a coarse report group.
fn movement_kind(movement_type: &str) -> &'static str {
    match movement_type {
        "opening" | "purchase" | "return" | "receipt" | "received" => "in",
        "issue" | "issued" | "consumed" => "issue",
        "sale" | "sold" => "sale",
        _ => "adjustment",
    }
}

/// Format the result of an item price update.
pub fn format_inventory_price_updated(item: &InventoryItem, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let name = item
        .name_dari
        .as_deref()
        .filter(|n| !n.trim().is_empty() && !en)
        .unwrap_or(&item.name);
    let mut out = String::new();
    out.push_str(if en {
        "✅ Prices updated"
    } else {
        "✅ قیمت‌ها به‌روزرسانی شد"
    });
    out.push('\n');
    out.push_str(&format!("{}: {}\n", if en { "Item" } else { "نام" }, name));
    if let Some(cost) = item.unit_cost {
        out.push_str(&format!(
            "{}: {}\n",
            if en { "Unit cost" } else { "قیمت خرید" },
            money(cost, &item.currency, lang)
        ));
    }
    if let Some(price) = item.selling_price {
        out.push_str(&format!(
            "{}: {}\n",
            if en {
                "Selling price"
            } else {
                "قیمت فروش"
            },
            money(price, &item.currency, lang)
        ));
    }
    out
}

/// Localized item display name (Dari name when the language is Dari).
fn item_display_name<'a>(item: &'a InventoryItem, lang: Language) -> &'a str {
    let en = matches!(lang, Language::English);
    item.name_dari
        .as_deref()
        .filter(|n| !n.trim().is_empty() && !en)
        .unwrap_or(&item.name)
}

/// Prompt shown before an archive/delete/restore is executed. The buttons carry
/// the resolved database id, never the position, so a changed listing between
/// the request and the confirmation cannot target a different item.
pub fn format_inventory_lifecycle_confirm(
    item: &InventoryItem,
    action: &str,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let name = item_display_name(item, lang);
    match action {
        "archive" => {
            if en {
                format!(
                    "🗄️ Archive \"{name}\"?\n\nIt will leave the active inventory list, but its history stays in reports.\n\nConfirm archive or cancel."
                )
            } else {
                format!(
                    "🗄️ بایگانی «{name}»؟\n\nاین قلم از فهرست فعال حذف می‌شود، اما تاریخچهٔ آن در گزارش‌ها می‌ماند.\n\nتایید بایگانی یا لغو."
                )
            }
        }
        "delete" => {
            if en {
                format!(
                    "🗑️ Permanently delete \"{name}\"?\n\nThis is only allowed when the item has no stock and no history. It cannot be undone.\n\nConfirm delete or cancel."
                )
            } else {
                format!(
                    "🗑️ حذف دائمی «{name}»؟\n\nاین کار فقط زمانی مجاز است که قلم موجودی و تاریخچه نداشته باشد و قابل بازگشت نیست.\n\nتایید حذف یا لغو."
                )
            }
        }
        _ => {
            if en {
                format!(
                    "♻️ Restore \"{name}\" to the active list?\n\nConfirm restore or cancel."
                )
            } else {
                format!(
                    "♻️ بازگرداندن «{name}» به فهرست فعال؟\n\nتایید بازگردانی یا لغو."
                )
            }
        }
    }
}

pub fn format_inventory_archived(item: &InventoryItem, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let name = item_display_name(item, lang);
    if en {
        format!("🗄️ Archived \"{name}\". Its history is preserved and it no longer appears in the active inventory list.")
    } else {
        format!("🗄️ «{name}» بایگانی شد. تاریخچهٔ آن حفظ شد و دیگر در فهرست فعال انبار نمایش داده نمی‌شود.")
    }
}

pub fn format_inventory_restored(item: &InventoryItem, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let name = item_display_name(item, lang);
    if en {
        format!("♻️ Restored \"{name}\" to the active inventory list.")
    } else {
        format!("♻️ «{name}» به فهرست فعال انبار بازگردانده شد.")
    }
}

pub fn format_inventory_deleted(item: &InventoryItem, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let name = item_display_name(item, lang);
    if en {
        format!("🗑️ Deleted \"{name}\" permanently. It had no stock and no history.")
    } else {
        format!("🗑️ «{name}» به‌طور دائمی حذف شد. این قلم موجودی و تاریخچه نداشت.")
    }
}

pub fn format_inventory_position_unknown(position: i64, count: i64, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    if en {
        if count == 0 {
            "There are no active inventory items to reference.".to_string()
        } else {
            format!(
                "Item number {position} is out of range. There are {count} active item(s); use a number from 1 to {count}, or name the item."
            )
        }
    } else if count == 0 {
        "هیچ قلم فعالی در انبار برای ارجاع وجود ندارد.".to_string()
    } else {
        format!(
            "شمارهٔ {position} در محدوده نیست. {count} قلم فعال وجود دارد؛ شماره‌ای از ۱ تا {count} بدهید یا نام قلم را بنویسید."
        )
    }
}

pub fn format_inventory_lifecycle_needs_target(lang: Language) -> String {
    let en = matches!(lang, Language::English);
    if en {
        "Which item? Name it or give its number in the inventory list (for example \"archive item number 4\").".to_string()
    } else {
        "کدام قلم؟ نام آن را بنویسید یا شماره‌اش را در فهرست انبار بدهید (مثلاً «قلم شماره ۴ را بایگانی کن»).".to_string()
    }
}

pub fn format_inventory_help(lang: Language) -> String {
    // Single source of truth: the centralized, context-aware help text.
    format_help(lang, "inventory")
}

/// Format an inventory valuation: total current stock value by currency.
pub fn format_inventory_valuation(summary: &InventorySummary, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let mut out = String::new();
    out.push_str(if en {
        "💰 Inventory Valuation\n\n"
    } else {
        "💰 ارزیابی انبار\n\n"
    });
    if summary.value_by_currency.is_empty() {
        out.push_str(if en {
            "No inventory items are registered yet."
        } else {
            "هیچ قلم انباری ثبت نشده است."
        });
        return out;
    }
    for entry in &summary.value_by_currency {
        let total = entry.total;
        let label = if en {
            format!("{} {}", entry.currency, decimal(total, lang))
        } else {
            format!("{} {}", decimal(total, lang), entry.currency)
        };
        out.push_str(&format!("• {}\n", label));
    }
    out
}

/// Centralized multilingual help system. Context-aware: inventory, expense,
/// employee, machinery, or general. Never creates records or consumes pending
/// interactions — it only returns localized instructions.
pub fn format_help(lang: Language, context: &str) -> String {
    let en = matches!(lang, Language::English);
    match context {
        "inventory" => {
            if en {
                "📦 Inventory — how to use it\n\n\
                 The four stock operations are different:\n\
                 • ADD — increases stock by N: \"add 50 containers of Engine Oil 25L\" (50 → 100 if 50 already there)\n\
                 • REMOVE / issue / consume — decreases stock by N: \"50 containers of Engine Oil used\", \"reduce 20 bags of cement\"\n\
                 • ADJUST UP / DOWN — changes stock by N in a direction: \"adjust 5 containers of Engine Oil 25L up\" (+5), \"adjust 5 containers of Engine Oil 25L down\" (−5)\n\
                 • SET — sets the stock to an exact absolute number (not a delta): \"set stock of Engine Oil 25L to 40\"\n\n\
                 More commands:\n\
                 • Register a new item: \"add 50 containers of Engine Oil 25L, cost $80 each, selling price $98\"\n\
                 • Receive stock into an existing item: \"receive 10 containers of Engine Oil 25L\"\n\
                 • Issue stock to a destination: \"issue 2 containers of Engine Oil 25L to Mahmood Excavator 5\"\n\
                 • Record a sale: \"sell 2 containers of Engine Oil 25L to Mahmood Excavator 5\"\n\
                 • Check stock: \"show inventory\" or \"show stock\"\n\
                 • List low-stock items: \"low stock items\" (an item is low when its stock is at or below its own minimum level)\n\
                 • Search items: \"search inventory for Engine Oil\"\n\
                 • Inventory value: \"inventory valuation\"\n\
                 • Update prices: \"set cost 5000 sale 6000 for Engine Oil 25L\"\n\
                 • Archive an item (its history stays in reports): \"archive item number 4\"\n\
                 • Restore an archived item: \"restore item number 4\"\n\
                 • Permanently delete (only when it has no stock and no movement history): \"delete item number 4\"\n\
                 • If an item still has movement history, permanent delete is refused — archive it instead so its history is preserved, then confirm with yes."
                    .to_string()
            } else {
                "📦 گدام — راهنما\n\n\
                 چهار عملیات موجودی با هم فرق دارند:\n\
                 • افزودن (ADD) — موجودی را N تا زیاد می‌کند: «۵۰ کانتینر روغن موتور را اضافه کن» (اگر ۵۰ بود، ۱۰۰ می‌شود)\n\
                 • کاهش / اخراج / مصرف (REMOVE) — موجودی را N تا کم می‌کند: «۵۰ کانتینر روغن موتور مصرف شد»، «۲۰ بوری سمنت را کم کن»\n\
                 • تنظیم بالا/پایین (ADJUST UP/DOWN) — موجودی را N تا در یک جهت تغییر می‌دهد: «۵ کانتینر روغن موتور را بالا تنظیم کن» (+۵)، «۵ کانتینر روغن موتور را پایین تنظیم کن» (−۵)\n\
                 • تعیین مقدار دقیق (SET) — موجودی را روی یک عدد مطلق می‌گذارد (نه اختلاف): «موجودی روغن موتور را ۴۰ کن»\n\n\
                 دستورهای بیشتر:\n\
                 • ثبت قلم جدید: «۵۰ کانتینر روغن موتور، قیمت هر کدام ۸۰ دالر، قیمت فروش ۹۸ دالر را ثبت کن»\n\
                 • دریافت موجودی برای قلم موجود: «۱۰ کانتینر روغن موتور را دریافت کن»\n\
                 • اخراج مواد از گدام: «۲ کانتینر روغن موتور را به ماشین بده»\n\
                 • ثبت فروش: «۲ کانتینر روغن موتور را به محمود بفروش»\n\
                 • بررسی موجودی: «موجودی را نشان بده»\n\
                 • قلم‌های موجودی کم: «موجودی کم را نشان بده» (قلمی که موجودی‌اش برابر یا کمتر از حداقل خودش باشد)\n\
                 • جستجوی قلم: «جستجو در گدام روغن موتور»\n\
                 • ارزش گدام: «ارزش انبار»\n\
                 • به‌روزرسانی قیمت: «قیمت خرید ۵۰۰۰ فروش ۶۰۰۰ برای روغن موتور را تنظیم کن»\n\
                 • بایگانی قلم (تاریخچه در گزارش‌ها می‌ماند): «قلم شماره ۴ را بایگانی کن»\n\
                 • بازگردانی قلم بایگانی‌شده: «قلم شماره ۴ را بازگردان»\n\
                 • حذف دائمی (فقط وقتی موجودی و تاریخچهٔ حرکت ندارد): «قلم شماره ۴ را حذف کن»\n\
                 • اگر قلم تاریخچهٔ حرکت دارد، حذف دائمی رد می‌شود — آن را بایگانی کنید تا تاریخچه حفظ شود و با «بله» تایید کنید."
                    .to_string()
            }
        }
        "expense" => {
            if en {
                "💸 Expenses — how to use it\n\n\
                 • Record an expense: \"spent 10,000 AFN on fuel\"\n\
                 • Today's expenses: \"what are today's expenses?\"\n\
                 • Last month: \"show last month's expenses\"\n\
                 • By category: \"list fuel expenses\"\n\
                 • Total: \"how much did we spend this month?\"\n\
                 • Paid to someone: \"show expenses paid to Ahmad\""
                    .to_string()
            } else {
                "💸 مصارف — راهنما\n\n\
                 • ثبت مصرف: «۱۰٬۰۰۰ افغانی برای تیل خرج کردم»\n\
                 • مصارف امروز: «مصارف امروز را نشان بده»\n\
                 • ماه گذشته: «مصارف ماه گذشته را نشان بده»\n\
                 • بر اساس دسته: «مصارف تیل را نشان بده»\n\
                 • مجموع: «مجموع مصارف این ماه چقدر است؟»\n\
 • پرداخت شده به کسی: «مصارف پرداخت‌شده به احمد را نشان بده»"
                    .to_string()
            }
        }
        "employee" => {
            if en {
                "👥 Employees — how to use it\n\n\
                 • Ask about employees: \"show employees\"\n\
                 • Employee queries are read-only and only report existing records."
                    .to_string()
            } else {
                "👥 کارکنان — راهنما\n\n\
                 • پرس و جوی کارکنان: «کارکنان را نشان بده»\n\
                 • پرس و جوهای کارکنان فقط خواندند است و فقط اطلاعات ثبت‌شده را می‌خوانند."
                    .to_string()
            }
        }
        "machinery" => {
            if en {
                "🚜 Machinery — how to use it\n\n\
                 • Ask about machinery: \"show machinery\"\n\
                 • Machinery queries are read-only and only report existing records."
                    .to_string()
            } else {
                "🚜 ماشین‌آلات — راهنما\n\n\
                 • پرس و جوی ماشین‌آلات: «ماشین‌آلات را نشان بده»\n\
                 • پرس و جوهای ماشین‌آلات فقط خواندند است و فقط اطلاعات ثبت‌شده را می‌خوانند."
                    .to_string()
            }
        }
        _ => {
            if en {
                "👋 Hello! I'm Yakshi, your financial assistant.\n\n\
                 • Expenses: \"what are today's expenses?\"\n\
                 • Inventory: \"show inventory\" or \"add 50 containers of Engine Oil 25L\"\n\
                 • Employees: \"show employees\"\n\
                 • Machinery: \"show machinery\"\n\
                 • Help: ask \"help inventory\" or \"help expense\"\n\
                 I only report records that exist; I never invent amounts."
                    .to_string()
            } else {
                "👋 سلام! من یخشی هستم، دستیار مالی شما.\n\n\
                 • مصارف: «مصارف امروز را نشان بده»\n\
                 • انبار: «موجودی را نشان بده» یا «۵۰ کانتینر روغن موتور ۲۵ لیتری را به انبار اضافه کن»\n\
                 • کارکنان: «کارکنان را نشان بده»\n\
                 • ماشین‌آلات: «ماشین‌آلات را نشان بده»\n\
                 • راهنما: «راهنمای انبار» یا «راهنمای مصارف» بپرسید\n\
                 من فقط اطلاعات ثبت‌شده را می‌خوانم و مبلغ نمی‌سازم."
                    .to_string()
            }
        }
    }
}

/// Backward-compatible wrapper: general help text.
pub(crate) fn help_text(lang: Language) -> String {
    format_help(lang, "general")
}

pub fn format_inventory_adjusted(item: &InventoryItem, delta: Decimal, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let name = item
        .name_dari
        .as_deref()
        .filter(|s| !s.trim().is_empty() && !en)
        .unwrap_or(&item.name);
    let mut out = String::new();
    out.push_str(if en {
        "✅ Stock updated"
    } else {
        "✅ موجودی به‌روز شد"
    });
    out.push_str("\n\n");
    out.push_str(&format!("{}: {}\n", if en { "Name" } else { "نام" }, name));
    out.push_str(&format!(
        "{}: {}{} {}\n",
        if en { "Change" } else { "تغییر" },
        if delta > Decimal::ZERO { "+" } else { "" },
        decimal(delta, lang),
        unit_label_qty(&item.unit, delta.abs(), lang)
    ));
    out.push_str(&format!(
        "{}: {} {}\n",
        if en {
            "New level"
        } else {
            "موجودی جدید"
        },
        decimal(item.current_stock, lang),
        unit_label_qty(&item.unit, item.current_stock, lang)
    ));
    if item.current_stock <= item.min_stock_level {
        out.push_str(if en {
            "⚠️ Stock is at or below the minimum level."
        } else {
            "⚠️ موجودی به حداقل رسیده یا کمتر است."
        });
    }
    out
}

/// Localized unit label. English labels pluralize for quantities other than 1;
/// Dari uses the invariant noun (بوری/کیلو/...).
pub fn unit_label(unit: &str, lang: Language) -> String {
    if matches!(lang, Language::English) {
        unit.to_string()
    } else {
        match unit {
            "bag" => "بوری".to_string(),
            "kg" => "کیلو".to_string(),
            "ton" => "تن".to_string(),
            "liter" => "لیتر".to_string(),
            "piece" => "عدد".to_string(),
            "meter" => "متر".to_string(),
            "roll" => "رول".to_string(),
            "container" => "کانتینر".to_string(),
            "can" => "قوطی".to_string(),
            "drum" => "درم".to_string(),
            "bottle" => "بطری".to_string(),
            "gallon" => "گیلن".to_string(),
            other => other.to_string(),
        }
    }
}

/// Unit label pluralized for a quantity (English only; Dari is invariant).
pub fn unit_label_qty(unit: &str, quantity: Decimal, lang: Language) -> String {
    if matches!(lang, Language::English) {
        let singular = quantity == Decimal::ONE;
        match unit {
            "bag" => if singular { "bag" } else { "bags" }.to_string(),
            "kg" => if singular { "kg" } else { "kgs" }.to_string(),
            "ton" => if singular { "ton" } else { "tons" }.to_string(),
            "liter" => if singular { "liter" } else { "liters" }.to_string(),
            "piece" => if singular { "piece" } else { "pieces" }.to_string(),
            "meter" => if singular { "meter" } else { "meters" }.to_string(),
            "roll" => if singular { "roll" } else { "rolls" }.to_string(),
            "container" => if singular { "container" } else { "containers" }.to_string(),
            "can" => if singular { "can" } else { "cans" }.to_string(),
            "drum" => if singular { "drum" } else { "drums" }.to_string(),
            "bottle" => if singular { "bottle" } else { "bottles" }.to_string(),
            "gallon" => if singular { "gallon" } else { "gallons" }.to_string(),
            other => other.to_string(),
        }
    } else {
        unit_label(unit, lang)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yakassist_core::RecordId;
    use yakassist_finance::models::{ExpenseRecord, ExpenseTotal};

    fn record(description: &str, amount: Decimal) -> ExpenseRecord {
        ExpenseRecord {
            id: RecordId::new(),
            reference: "TXN-1".into(),
            transaction_date: NaiveDate::from_ymd_opt(2026, 11, 25).unwrap(),
            amount,
            currency: Currency::AFN,
            description: Some(description.into()),
            contact_name: None,
            project_name: None,
            status: "posted".into(),
        }
    }

    #[test]
    fn formats_english_list() {
        let records = vec![record("Fuel", Decimal::new(8500, 0))];
        let summary = ExpenseSummary {
            by_currency: vec![ExpenseTotal {
                currency: Currency::AFN,
                total: Decimal::new(8500, 0),
                count: 1,
            }],
            by_category: vec![],
            count: 1,
        };
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let spec = DateRangeSpec::Today;
        let out = format_expense_list(
            &records,
            &summary,
            &spec,
            spec.resolve(today),
            today,
            Language::English,
        );
        assert!(out.contains("Today's Expenses"));
        assert!(out.contains("1. Fuel — AFN 8,500"));
        assert!(out.contains("Transactions: 1"));
    }

    #[test]
    fn formats_dari_list_with_persian_digits() {
        let records = vec![record("تیل", Decimal::new(8500, 0))];
        let summary = ExpenseSummary {
            by_currency: vec![ExpenseTotal {
                currency: Currency::AFN,
                total: Decimal::new(8500, 0),
                count: 1,
            }],
            by_category: vec![],
            count: 1,
        };
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let spec = DateRangeSpec::Today;
        let out = format_expense_list(
            &records,
            &summary,
            &spec,
            spec.resolve(today),
            today,
            Language::Dari,
        );
        assert!(out.contains("مصارف امروز"));
        assert!(out.contains("۸٬۵۰۰ افغانی"));
        assert!(out.contains("تعداد معاملات: ۱"));
    }

    #[test]
    fn formats_empty_list() {
        let summary = ExpenseSummary::default();
        let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
        let spec = DateRangeSpec::Today;
        let out = format_expense_list(
            &[],
            &summary,
            &spec,
            spec.resolve(today),
            today,
            Language::English,
        );
        assert!(out.contains("No expenses were recorded"));
    }

    #[test]
    fn decimal_grouping() {
        assert_eq!(decimal(Decimal::new(12100, 0), Language::English), "12,100");
        assert_eq!(decimal(Decimal::new(12100, 0), Language::Dari), "۱۲٬۱۰۰");
    }

    #[test]
    fn formats_inventory_list_english() {
        let items = vec![InventoryItem {
            id: RecordId::new(),
            name: "Cement".into(),
            name_dari: Some("سمنت".into()),
            category: Some("materials".into()),
            unit: "bag".into(),
            current_stock: Decimal::new(4000, 1),
            min_stock_level: Decimal::new(1000, 1),
            unit_cost: Some(Decimal::new(32000, 0)),
            selling_price: None,
            currency: Currency::AFN,
            status: "active".into(),
        }];
        let summary = InventorySummary {
            item_count: 1,
            low_stock_count: 0,
            value_by_currency: vec![ExpenseTotal {
                currency: Currency::AFN,
                total: Decimal::new(1280000, 0),
                count: 1,
            }],
        };
        let out = format_inventory_list(&items, &summary, false, Language::English);
        assert!(out.contains("📦 Inventory"));
        assert!(out.contains("1. Cement — 400 bags"));
        assert!(out.contains("(min 100 bags)"));
        assert!(out.contains("AFN 32,000/unit"));
        assert!(out.contains("Items: 1"));
    }

    #[test]
    fn formats_inventory_list_dari() {
        let items = vec![InventoryItem {
            id: RecordId::new(),
            name: "Cement".into(),
            name_dari: Some("سمنت".into()),
            category: Some("materials".into()),
            unit: "bag".into(),
            current_stock: Decimal::new(4000, 1),
            min_stock_level: Decimal::new(1000, 1),
            unit_cost: None,
            selling_price: None,
            currency: Currency::AFN,
            status: "active".into(),
        }];
        let summary = InventorySummary {
            item_count: 1,
            low_stock_count: 1,
            value_by_currency: vec![],
        };
        let out = format_inventory_list(&items, &summary, true, Language::Dari);
        assert!(out.contains("⚠️ موجودی کم"));
        assert!(out.contains("۱. سمنت — ۴۰۰ بوری"));
        assert!(out.contains("(حداقل ۱۰۰ بوری)"));
        assert!(out.contains("اقلام: ۱"));
        assert!(out.contains("موجودی کم: ۱"));
    }

    #[test]
    fn formats_inventory_empty() {
        let summary = InventorySummary::default();
        let out = format_inventory_list(&[], &summary, false, Language::English);
        assert!(out.contains("No inventory items are recorded."));
        let out = format_inventory_list(&[], &summary, false, Language::Dari);
        assert!(out.contains("هیچ قلمی در انبار ثبت نشده است."));
    }

    #[test]
    fn formats_inventory_added_and_adjusted() {
        let item = InventoryItem {
            id: RecordId::new(),
            name: "Cement".into(),
            name_dari: Some("سمنت".into()),
            category: None,
            unit: "bag".into(),
            current_stock: Decimal::new(5000, 1),
            min_stock_level: Decimal::new(1000, 1),
            unit_cost: Some(Decimal::new(32000, 0)),
            selling_price: None,
            currency: Currency::AFN,
            status: "active".into(),
        };
        let added = format_inventory_added(&item, Language::English);
        assert!(added.contains("✅ Item saved to inventory"));
        assert!(added.contains("Quantity: 500 bags"));
        assert!(added.contains("Unit cost: AFN 32,000"));

        let adjusted = format_inventory_adjusted(&item, Decimal::new(-1000, 1), Language::English);
        assert!(adjusted.contains("Change: -100 bags"));
        assert!(adjusted.contains("New level: 500 bags"));

        // An item at or below its minimum triggers the warning.
        let low_item = InventoryItem {
            current_stock: Decimal::new(1000, 1),
            min_stock_level: Decimal::new(1000, 1),
            ..item.clone()
        };
        let warned =
            format_inventory_adjusted(&low_item, Decimal::new(-1000, 1), Language::English);
        assert!(warned.contains("at or below the minimum"));
    }

    #[test]
    fn format_help_inventory_context() {
        let en = super::format_help(Language::English, "inventory");
        assert!(en.contains("Inventory"));
        assert!(en.contains("ADD"));
        assert!(en.contains("REMOVE"));
        assert!(en.contains("ADJUST"));
        assert!(en.contains("SET"));
        assert!(en.contains("selling price"));
        // Lifecycle commands must be discoverable in help.
        assert!(en.contains("Archive an item"));
        assert!(en.contains("Restore an archived item"));
        assert!(en.contains("permanent delete"));
        assert!(en.contains("permanent delete is refused"));
        let dari = super::format_help(Language::Dari, "inventory");
        assert!(dari.contains("انبار"));
        assert!(dari.contains("افزودن"));
        assert!(dari.contains("کاهش"));
        assert!(dari.contains("تنظیم"));
        assert!(dari.contains("تعیین"));
        assert!(dari.contains("بایگانی قلم"));
        assert!(dari.contains("بازگردانی قلم"));
        assert!(dari.contains("حذف دائمی"));
    }

    #[test]
    fn format_help_general_context() {
        let en = super::format_help(Language::English, "general");
        assert!(en.contains("Hello"));
        assert!(en.contains("Yakshi"));
        let dari = super::format_help(Language::Dari, "general");
        assert!(dari.contains("سلام"));
        assert!(dari.contains("یخشی"));
    }

    #[test]
    fn format_help_expense_context() {
        let en = super::format_help(Language::English, "expense");
        assert!(en.contains("Expenses"));
        assert!(en.contains("Record an expense"));
        let dari = super::format_help(Language::Dari, "expense");
        assert!(dari.contains("مصارف"));
        assert!(dari.contains("ثبت مصرف"));
    }

    #[test]
    fn valuation_never_mixes_currencies() {
        let summary = InventorySummary {
            item_count: 2,
            low_stock_count: 0,
            value_by_currency: vec![
                ExpenseTotal {
                    currency: Currency::AFN,
                    total: Decimal::from(12000),
                    count: 1,
                },
                ExpenseTotal {
                    currency: Currency::USD,
                    total: Decimal::from(1200),
                    count: 1,
                },
            ],
        };
        let en = super::format_inventory_valuation(&summary, Language::English);
        assert!(en.contains("AFN 12,000"));
        assert!(en.contains("USD 1,200"));
        assert!(!en.contains("13,200"), "currencies must never be summed");

        let dari = super::format_inventory_valuation(&summary, Language::Dari);
        assert!(dari.contains("۱۲٬۰۰۰ AFN") || dari.contains("12,000 AFN") || dari.contains("AFN"));
        assert!(!dari.contains("جمع:"));
    }
}
