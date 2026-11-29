use super::{FailureValues, Mutation, ReturnValues, Write};

impl Write {
    pub(crate) fn unconditional(delete: bool) -> Self {
        let mutation = if delete {
            Mutation::Delete
        } else {
            Mutation::Put
        };
        Self {
            mutation,
            condition: None,
            values: ReturnValues::None,
            failure_values: FailureValues::None,
        }
    }
}
