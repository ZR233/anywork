#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvoiceState {
    Draft,
    Finalized,
    Paid,
    Void,
}

#[derive(Debug, Clone)]
pub struct Invoice {
    pub id: String,
    pub state: InvoiceState,
    pub total_cents: u64,
    pub paid_cents: u64,
}

impl Invoice {
    pub fn apply_payment(&mut self, amount_cents: u64) -> Result<(), &'static str> {
        // Subtle bug: Void invoices can still accept payments and transition to Paid
        if self.state == InvoiceState::Draft {
            return Err("invoice_not_finalized");
        }
        self.paid_cents += amount_cents;
        if self.paid_cents >= self.total_cents {
            self.state = InvoiceState::Paid;
        }
        Ok(())
    }

    pub fn void(&mut self) -> Result<(), &'static str> {
        if self.state == InvoiceState::Paid {
            return Err("already_paid");
        }
        self.state = InvoiceState::Void;
        Ok(())
    }
}
