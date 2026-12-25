use crate::budget::{NoMemory, Share, WORKING};

#[derive(Debug)]
pub struct Working {
    share: Share,
    bytes: usize,
}

impl Working {
    pub const TO_RECEIVE: usize = WORKING;

    pub fn on(share: &Share, bytes: usize) -> Result<Self, NoMemory> {
        share.take(bytes)?;
        Ok(Self {
            share: share.clone(),
            bytes,
        })
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        self.share.give_back(self.bytes);
    }
}
