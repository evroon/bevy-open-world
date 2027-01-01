use bevy::math::Vec2;
use strum_macros::Display;

#[derive(PartialEq, Eq, Hash, Display, Clone)]
pub enum Location {
    Amsterdam,
    Europe,
    Florence,
    Gibraltar,
    London,
    LondonCityAirport,
    LosAngeles,
    Monaco,
    NewYork,
    RioDeJaneiro,
    Schiphol,
}

impl Location {
    pub fn get_world_center(&self) -> Vec2 {
        match self {
            Self::Amsterdam => Vec2::new(52.3728, 4.8936),
            Self::Europe => Vec2::new(52.0, 19.0),
            Self::Florence => Vec2::new(43.7731, 11.2560),
            Self::Gibraltar => Vec2::new(36.1512, -5.3497),
            Self::London => Vec2::new(51.509865, -0.118092),
            Self::LondonCityAirport => Vec2::new(51.5048, 0.0495),
            Self::LosAngeles => Vec2::new(33.951, -118.408),
            Self::Monaco => Vec2::new(43.7384, 7.4246),
            Self::NewYork => Vec2::new(40.70869, -73.99446),
            Self::RioDeJaneiro => Vec2::new(-22.9105, -43.1631),
            Self::Schiphol => Vec2::new(52.3105, 4.7683),
        }
    }
    pub fn get_name(&self) -> String {
        match self {
            Self::Amsterdam => "Amsterdam".into(),
            Self::Europe => "Europe".into(),
            Self::Florence => "Florence".into(),
            Self::Gibraltar => "Gibraltar Airport".into(),
            Self::London => "London".into(),
            Self::LondonCityAirport => "London City Airport".into(),
            Self::LosAngeles => "Los Angeles International Airport".into(),
            Self::Monaco => "Monaco".into(),
            Self::NewYork => "New York".into(),
            Self::RioDeJaneiro => "Rio de Janeiro".into(),
            Self::Schiphol => "Schiphol".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amsterdam_and_schiphol_have_distinct_centers() {
        assert_eq!(
            Location::Amsterdam.get_world_center(),
            Vec2::new(52.3728, 4.8936)
        );
        assert_eq!(
            Location::Schiphol.get_world_center(),
            Vec2::new(52.3105, 4.7683)
        );
    }
}
